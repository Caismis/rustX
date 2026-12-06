use super::*;
use crate::CanonicalStore;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::events::types::RuntimeEventEnvelope;

use chrono::{TimeZone, Utc};

use crate::model::snapshot::ModelRequestOwner;
use rustx_types::model::auxiliary::{
    AuxiliaryAttribution, AuxiliaryBusinessSource, AuxiliaryCallOutcome, AuxiliaryCallStart,
    AuxiliaryCommitDisposition, AuxiliaryFingerprint, AuxiliaryFinishReason,
    AuxiliaryInputEvidence, AuxiliaryObservedProviderTerminal, AuxiliaryRequestEvidence,
    AuxiliaryRequestStart, AuxiliaryUsageCompleteness,
};
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::model::types::ModelUsage;
use rustx_types::runtime::identity::{AuxiliaryCallId, ConversationId, EventId, RequestId};

const FACTS_PER_CALL: u64 = 4;
const MEASUREMENT_MODEL: &str = "gpt-5-mini";

fn measurement_timestamp() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 19, 8, 0, 0)
        .single()
        .unwrap()
}

fn measurement_id(prefix: &str, ordinal: u64) -> String {
    format!("{prefix}019a0000-0000-7000-8000-{ordinal:012x}")
}

fn measurement_fingerprint(ordinal: u64, salt: u64) -> AuxiliaryFingerprint {
    AuxiliaryFingerprint::new(format!("{:064x}", ordinal * 2 + salt)).unwrap()
}

fn measurement_usage() -> ModelUsage {
    ModelUsage {
        input_tokens: Some(8),
        output_tokens: Some(3),
        total_tokens: Some(11),
        details: None,
    }
}

fn auxiliary_envelope(
    store: &SqliteConversationStore,
    event_id: String,
    event: RuntimeEvent,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: measurement_timestamp(),
        event,
    }
}

fn commit_completed_one_request_call(
    store: &SqliteConversationStore,
    ordinal: u64,
) -> Result<(), String> {
    let call_id = AuxiliaryCallId::parse(measurement_id("aux_", ordinal))
        .map_err(|error| format!("fixture Call identity: {error}"))?;
    let request_id = RequestId::new(measurement_id("req_", ordinal));
    let timestamp = measurement_timestamp();

    let call = AuxiliaryCallStart {
        call_id: call_id.clone(),
        purpose: AuxiliaryAttribution::new("summary").unwrap(),
        trigger: AuxiliaryAttribution::new("automatic").unwrap(),
        business_source: AuxiliaryBusinessSource::Independent,
        input: AuxiliaryInputEvidence::Temporary,
        semantic_input_fingerprint: measurement_fingerprint(ordinal, 0),
        invocation_fingerprint: measurement_fingerprint(ordinal, 1),
        selected_message_ids: Vec::new(),
    };
    let call_receipt = store
        .commit_auxiliary_call_start(&call, timestamp)
        .map_err(|error| format!("commit Call start: {error:?}"))?;
    if call_receipt.disposition != AuxiliaryCommitDisposition::NewlyCommitted {
        return Err(format!(
            "Call {ordinal} was not newly committed: {:?}",
            call_receipt.disposition
        ));
    }

    let request = AuxiliaryRequestStart {
        invocation: rustx_types::model::auxiliary::fixture_invocation_identity(),
        call_id: call_id.clone(),
        ordinal: 0,
        request_id: request_id.clone(),
        model: MEASUREMENT_MODEL.into(),
    };
    let request_receipt = store
        .commit_auxiliary_request_start(&request, timestamp)
        .map_err(|error| format!("commit request start: {error:?}"))?;
    if request_receipt.disposition != AuxiliaryCommitDisposition::NewlyCommitted {
        return Err(format!(
            "request {ordinal} was not newly committed: {:?}",
            request_receipt.disposition
        ));
    }

    let usage = measurement_usage();
    let request_terminal = auxiliary_envelope(
        store,
        format!("auxiliary-request-completed:{request_id}"),
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Auxiliary {
                call_id: call_id.clone(),
                ordinal: 0,
            },
            request_id: request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage: Some(usage.clone()),
            generation: None,
        },
    );
    let call_settled = auxiliary_envelope(
        store,
        format!("auxiliary-call-settled:{call_id}"),
        RuntimeEvent::AuxiliaryCallSettled {
            call_id,
            outcome: AuxiliaryCallOutcome::Completed,
            request_evidence: Some(AuxiliaryRequestEvidence {
                request_id,
                observed_provider_terminal: Some(AuxiliaryObservedProviderTerminal::Completed {
                    finish_reason: AuxiliaryFinishReason::Stop,
                }),
                usage: Some(usage),
                usage_completeness: AuxiliaryUsageCompleteness::Complete,
                remote_execution_uncertainty: false,
            }),
        },
    );
    let settlement = store
        .commit_auxiliary_request_settlement(request_terminal, call_settled)
        .map_err(|error| format!("commit request settlement: {error:?}"))?;
    if settlement.disposition != AuxiliaryCommitDisposition::NewlyCommitted {
        return Err(format!(
            "request {ordinal} settlement was not newly committed: {:?}",
            settlement.disposition
        ));
    }
    Ok(())
}

#[test]
fn bounded_work_auxiliary_turn_sql_is_flat_across_retained_calls() {
    use crate::sqlite::query_work::{self, HISTORY_SIZES};
    let mut samples = Vec::new();
    for size in HISTORY_SIZES {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        store.initialize(&[]).unwrap();
        for ordinal in 1..=size {
            commit_completed_one_request_call(&store, ordinal as u64).unwrap();
        }
        query_work::capture(&store.lock().unwrap());
        commit_completed_one_request_call(&store, size as u64 + 1).unwrap();
        let cut = store.auxiliary_audit_cut().unwrap();
        let call = AuxiliaryCallId::parse(measurement_id("aux_", size as u64 + 1)).unwrap();
        assert!(store.load_auxiliary_call(&call, cut).unwrap().is_some());
        samples.push((size, query_work::finish(&store.lock().unwrap())));
        // Dense offsets are derived at read time, so counting an expanding cut
        // is separate from the fixed-cost write and keyed Call lookup.
        let page = store
            .read_auxiliary_audit(cut, Some(size as u64 * FACTS_PER_CALL), 4)
            .unwrap();
        assert_eq!(page.records.len(), 4);
    }
    let baseline = &samples[0].1;
    assert!(
        !baseline.is_empty(),
        "the SQLite work probe must capture the turn"
    );
    for (history, statements) in &samples {
        assert_eq!(statements.len(), baseline.len());
        for (sql, work) in statements {
            let first = &baseline[sql];
            assert_eq!(work.steps, first.steps, "history {history}: {sql}");
            assert_eq!(work.calls, first.calls, "history {history}: {sql}");
            assert_eq!(work.sorts, 0, "history {history}: {sql}");
            assert_eq!(work.automatic, 0, "history {history}: {sql}");
            assert_eq!(work.scans, first.scans, "history {history}: {sql}");
        }
    }
}
