use super::{ObservationEventWitness, StoreError};
use crate::sqlite::observation_codec as codec;

type Record = (
    Option<crate::observation::OccupancyObservation>,
    bool,
    u64,
    Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    Option<rustx_identity::EventId>,
    Option<rustx_identity::AttemptId>,
    Option<rustx_identity::TurnId>,
    chrono::DateTime<chrono::Utc>,
    (
        String,
        Option<crate::observation::RequestOwnerKind>,
        Option<rustx_identity::AuxiliaryCallId>,
    ),
    Option<rustx_events::types::ToolObservationOccurrence>,
    Option<u64>,
    serde_json::Value,
    Vec<crate::observation::ObservationEventField>,
    bool,
);

fn fields(value: &ObservationEventWitness) -> impl serde::Serialize + '_ {
    (
        &value.occupancy,
        value.source_unavailable,
        value.sequence,
        value.transcript_cursor,
        &value.event_id,
        &value.attempt_id,
        &value.turn_id,
        &value.timestamp,
        (&value.event_kind, &value.owner, &value.auxiliary_call_id),
        &value.tool_occurrence,
        value.canonical_ledger_position,
        &value.value,
        &value.fields,
        value.deferred,
    )
}

pub fn encode(value: &ObservationEventWitness) -> Result<Vec<u8>, StoreError> {
    codec::encode(value, &fields(value), 16384 - 128)
}

pub fn decode(bytes: &[u8]) -> Result<ObservationEventWitness, StoreError> {
    let (
        occupancy,
        source_unavailable,
        sequence,
        transcript_cursor,
        event_id,
        attempt_id,
        turn_id,
        timestamp,
        (event_kind, owner, auxiliary_call_id),
        tool_occurrence,
        canonical_ledger_position,
        value,
        fields,
        deferred,
    ): Record = codec::decode(bytes)?;
    let witness = ObservationEventWitness {
        entry_position: None,
        trace_total: None,
        occupancy,
        source_unavailable,
        sequence,
        transcript_cursor,
        event_id,
        attempt_id,
        turn_id,
        owner,
        auxiliary_call_id,
        timestamp,
        event_kind,
        tool_occurrence,
        canonical_ledger_position,
        value,
        fields,
        deferred,
    };
    codec::validate_public(&witness, 16384)?;
    Ok(witness)
}
