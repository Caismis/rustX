//! Optional original publication evidence on the existing operation receipt.
//! Replay never recaptures a newer native cut or creates another Journal fact.
use super::{Connection, ConversationStoreError, OptionalExtension, Transaction, params, storage};
use crate::observation::{
    NativeObservationBatch, NativeObservationTransition, ObservationEventWitness,
    ObservationReadCut,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
const MAX: usize = 65_536;
#[derive(Serialize, Deserialize)]
struct Evidence {
    trace_total: Option<u64>,
    source_unavailable: bool,
    read_cut: ObservationReadCut,
    journal_range: Option<(u64, u64)>,
    witness: ObservationEventWitness,
}
fn digest(fingerprint: &str, sequence: u64, bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"rustx/compaction-publication/v2\0");
    digest.update(fingerprint.as_bytes());
    digest.update(sequence.to_le_bytes());
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
    format!("{:x}", digest.finalize())
}
pub fn index(
    transaction: &Transaction<'_>,
    sequence: u64,
    fingerprint: &str,
    batch: Option<&NativeObservationBatch>,
) -> Result<(), ConversationStoreError> {
    let _ = super::optional_display_layout(transaction, || {
        let batch = batch.ok_or_else(|| storage("original compaction publication unavailable"))?;
        let NativeObservationTransition::Single(witness) = &batch.transition else {
            return Err(storage("compaction publication family differs"));
        };
        let evidence = Evidence {
            trace_total: batch.trace_total,
            source_unavailable: batch.source_unavailable,
            read_cut: batch.read_cut.clone(),
            journal_range: batch.journal_range,
            witness: witness.clone(),
        };
        let bytes = rustx_types::observation::bounded::bounded_bytes(&evidence, MAX)
            .ok_or_else(|| storage("compaction publication exceeds bound"))?;
        let witness = digest(fingerprint, sequence, &bytes);
        let json = std::str::from_utf8(&bytes).expect("serialized JSON is UTF-8");
        transaction.execute("UPDATE entries SET record=json_set(record,'$.publication',json(?1),'$.publication_digest',?2) WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?3 AND context=3",params![json,witness,sequence]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(())
    })?;
    Ok(())
}
pub fn read(
    connection: &Connection,
    fingerprint: &str,
    original: &rustx_types::events::types::RuntimeEventEnvelope,
) -> Result<Option<std::sync::Arc<NativeObservationBatch>>, ConversationStoreError> {
    type Row = (Option<String>, Option<String>);
    let row:Option<Row>=connection.query_row("SELECT CASE WHEN octet_length(record->'$.publication')<=65536 THEN record->'$.publication' END, CASE WHEN octet_length(record->>'$.publication_digest')=64 THEN record->>'$.publication_digest' END FROM conversation_entries WHERE wire_conversation_id=?1 AND wire_sequence=?2 AND context=3",params![original.conversation_id.as_str(),original.sequence],|row|Ok((row.get(0)?,row.get(1)?))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some((Some(json), Some(witness))) = row else {
        return Err(storage("original compaction publication unavailable"));
    };
    if witness != digest(fingerprint, original.sequence, json.as_bytes()) {
        return Err(storage("original compaction publication corrupt"));
    }
    let evidence: Evidence = serde_json::from_str(&json)
        .map_err(|_| storage("original compaction publication corrupt"))?;
    if evidence.read_cut.read.conversation_id != original.conversation_id
        || evidence.read_cut.read.journal != original.sequence
        || evidence.witness.sequence != original.sequence
        || evidence.witness.event_kind != "compaction_completed"
        || evidence.journal_range != Some((original.sequence, original.sequence))
    {
        return Err(storage("original compaction publication identity differs"));
    }
    Ok(Some(std::sync::Arc::new(NativeObservationBatch {
        trace_total: evidence.trace_total,
        pending: None,
        source_unavailable: evidence.source_unavailable,
        failure: None,
        failure_deferred: false,
        failure_readable_end: 0,
        failure_sequence: None,
        finish_reason_deferred: false,
        finish_reason: None,
        read_cut: evidence.read_cut,
        journal_range: evidence.journal_range,
        canonical: None,
        transition: NativeObservationTransition::Single(evidence.witness),
    })))
}
