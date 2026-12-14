//! Finite display evidence captured by the original immutable activation owner.
use super::{Connection, ConversationStoreError, OptionalExtension, Transaction, params, storage};
use crate::observation::head::RuntimeClientProjectionHeadView;
use crate::projection::ProjectionCheckpoint;
use rustx_types::context::checkpoint::{CheckpointCandidate, ProjectionActivation};
use sha2::{Digest, Sha256};
pub const INHERITED_TRANSCRIPT_ANCHOR_SQL: &str = "SELECT coalesce((SELECT position FROM entries INDEXED BY entries_transcript_position_idx WHERE conversation_id=rustx_conversation_row() AND message_ordinal<=?1 AND transcript_kind='message' ORDER BY message_ordinal DESC LIMIT 1),0)";

const MAX: usize = 16_384;
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static READ_WORK: std::cell::Cell<(usize,usize)> = const {std::cell::Cell::new((0,0))}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_read_work() -> (usize, usize) {
    READ_WORK.with(|work| work.replace((0, 0)))
}
fn witness(fingerprint: &str, activation: &str, bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"rustx/projection-observation/v1\0");
    digest.update(fingerprint.as_bytes());
    digest.update(activation.as_bytes());
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
    format!("{:x}", digest.finalize())
}
fn summary(item: &rustx_types::context::checkpoint::CheckpointItem) -> Option<&str> {
    use rustx_types::context::checkpoint::CheckpointMessage;
    match &item.message {
        CheckpointMessage::Derived(derived)
            if derived
                .transformations
                .contains(&rustx_types::model::projected::SemanticTransformation::Summary) =>
        {
            match &derived.message {
                rustx_types::model::projected::ProjectedMessage::User { content, .. } => {
                    content.iter().find_map(|block| match block {
                        rustx_types::message::types::UserContentBlock::Text(text) => {
                            Some(text.text.as_str())
                        }
                        _ => None,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}
fn view(
    connection: &Connection,
    candidate: &CheckpointCandidate,
    activation: &ProjectionActivation,
) -> Result<RuntimeClientProjectionHeadView, ConversationStoreError> {
    use rustx_types::context::checkpoint::CheckpointMessage;
    let total = u32::try_from(candidate.items.len())
        .map_err(|_| storage("projection display count overflow"))?;
    let mut original_items = 0;
    let mut summary_preview = None;
    for item in candidate.items.iter() {
        let item = item?;
        original_items += u32::from(matches!(item.message, CheckpointMessage::Original(_)));
        if summary_preview.is_none() {
            summary_preview =
                summary(&item).map(|text| crate::observation::trace::TraceText::bounded(text, 512));
        }
    }
    // Local activation observes pending inputs and terminal controls as well as
    // canonical messages. An inherited activation instead
    // uses the destination's translated canonical prefix, never the source's T.
    let transcript_anchor: u64 = if activation.destination_installation.is_none() {
        connection.query_row(
            "SELECT coalesce(max(position),0) FROM visible_transcript",
            [],
            |row| row.get(0),
        )
    } else {
        connection.query_row(
            INHERITED_TRANSCRIPT_ANCHOR_SQL,
            [activation.ledger.0],
            |row| row.get(0),
        )
    }
    .map_err(|error| storage(error.to_string()))?;
    Ok(RuntimeClientProjectionHeadView {
        checkpoint_id: candidate.checkpoint_id.clone(),
        activation_id: activation.activation,
        transcript_anchor: crate::observation::transcript::RuntimeClientTranscriptCursor::new(
            transcript_anchor,
        ),
        base_frontier: candidate.base_frontier,
        activation_ledger: activation.ledger,
        origin: activation.origin.clone(),
        destination_installation: activation.destination_installation.clone(),
        original_items,
        derived_items: total - original_items,
        summary_preview,
    })
}
pub fn index(
    transaction: &Transaction<'_>,
    checkpoint: &ProjectionCheckpoint,
) -> Result<(), ConversationStoreError> {
    index_activation(
        transaction,
        &checkpoint.candidate,
        &checkpoint.fingerprint,
        &checkpoint.activation,
    )
}
/// Capture from the already validated native activation before its Completed J
/// witness is built. Contained layout failure affects only display availability;
/// transaction-integrity failure still aborts the original write.
pub fn index_activation(
    transaction: &Transaction<'_>,
    candidate: &CheckpointCandidate,
    fingerprint: &str,
    activation: &ProjectionActivation,
) -> Result<(), ConversationStoreError> {
    let _ = super::optional_display_layout(transaction, || {
        let value = view(transaction, candidate, activation)?;
        let bytes = rustx_types::observation::bounded::bounded_bytes(&value, MAX)
            .ok_or_else(|| storage("projection display header exceeds bound"))?;
        let native:Option<String>=transaction.query_row("SELECT CASE WHEN typeof(activation_digest)='text' AND octet_length(activation_digest)=64 THEN activation_digest END FROM checkpoint_heads WHERE activation=?1",[activation.activation.0],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let native =
            native.ok_or_else(|| storage("projection activation integrity unavailable"))?;
        let integrity = witness(fingerprint, &native, &bytes);
        let json = std::str::from_utf8(&bytes).expect("serialized JSON is UTF-8");
        let mut detail = None;
        for item in candidate.items.iter() {
            if let Some(text) = summary(item?.as_ref()) {
                if text.len() > 512 {
                    detail = Some(crate::observation::trace::TraceText::detail(text));
                }
                break;
            }
        }
        let encoded = serde_json::to_string(&detail).map_err(|e| storage(e.to_string()))?;
        let seal = witness(fingerprint, &native, encoded.as_bytes());
        transaction.execute("UPDATE entries SET record=json_set(record,'$.summary_detail',?4,'$.summary_detail_witness',?5,'$.observation_header',json(?1),'$.observation_header_witness',?2) WHERE conversation_id=rustx_conversation_row() AND position=(SELECT position FROM checkpoint_heads WHERE activation=?3)",params![json,integrity,activation.activation.0,encoded,seal]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(())
    })?;
    Ok(())
}
pub fn read(
    connection: &Connection,
    through: u64,
) -> Result<Option<RuntimeClientProjectionHeadView>, ConversationStoreError> {
    let Some(id) = crate::sqlite::projection::observation_head_id(connection, through)? else {
        return Ok(None);
    };
    read_id(connection, id, false).map(Some)
}
pub fn read_id(
    connection: &Connection,
    id: u64,
    detail: bool,
) -> Result<RuntimeClientProjectionHeadView, ConversationStoreError> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        u64,
        u64,
        Option<String>,
    );
    let row:Row=connection.query_row("SELECT CASE WHEN octet_length(a.observation_header)<=16384 THEN a.observation_header END,CASE WHEN octet_length(a.observation_header_witness)=64 THEN a.observation_header_witness END,CASE WHEN typeof(c.candidate_fingerprint)='text' AND octet_length(c.candidate_fingerprint)=64 AND c.candidate_fingerprint NOT GLOB '*[^0-9a-f]*' THEN c.candidate_fingerprint END,CASE WHEN typeof(a.activation_digest)='text' AND octet_length(a.activation_digest)=64 AND a.activation_digest NOT GLOB '*[^0-9a-f]*' THEN a.activation_digest END,CASE WHEN octet_length(a.checkpoint_id)<=1024 THEN a.checkpoint_id END,a.ledger_frontier,a.visible_journal,CASE WHEN octet_length(a.installation_id)<=1024 THEN a.installation_id END FROM checkpoint_heads a JOIN checkpoint_documents c ON c.checkpoint_id=a.checkpoint_id AND c.scope=a.conversation_id WHERE a.activation=?1",[id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.ok_or_else(||storage("projection display original row missing"))?;
    let (bytes, integrity, fingerprint, native, checkpoint, ledger, journal, installation) = row;
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| {
        let (rows, materialized) = work.get();
        let returned = bytes.as_ref().map_or(0, String::len)
            + integrity.as_ref().map_or(0, String::len)
            + fingerprint.as_ref().map_or(0, String::len)
            + native.as_ref().map_or(0, String::len)
            + checkpoint.as_ref().map_or(0, String::len)
            + installation.as_ref().map_or(0, String::len)
            + 16;
        work.set((rows + 1, materialized + returned));
    });
    let (Some(bytes), Some(integrity), Some(fingerprint), Some(native), Some(checkpoint)) =
        (bytes, integrity, fingerprint, native, checkpoint)
    else {
        return Err(storage("projection display source unavailable"));
    };
    if integrity != witness(&fingerprint, &native, bytes.as_bytes()) {
        return Err(storage("projection display integrity differs"));
    }
    let mut value: RuntimeClientProjectionHeadView =
        serde_json::from_str(&bytes).map_err(|_| storage("projection display header corrupt"))?;
    if value.activation_id.0 != id
        || value.checkpoint_id.as_str() != checkpoint
        || value.activation_ledger.0 != ledger
        || value
            .destination_installation
            .as_ref()
            .map(ToString::to_string)
            != installation
        || (installation.is_none()
            && (value.origin.completed_journal.0 != journal || value.origin.activation.0 != id))
    {
        return Err(storage("projection display original coordinates differ"));
    }
    if detail
        && value
            .summary_preview
            .as_ref()
            .is_some_and(|text| text.truncated)
    {
        let (body, seal): (String, String) = connection.query_row(
            "SELECT summary_detail, summary_detail_witness FROM checkpoint_heads WHERE activation=?1 AND octet_length(summary_detail)<=?2 AND octet_length(summary_detail_witness)=64",
            params![id, 6 * crate::observation::trace::bounds::TRACE_DETAIL_TEXT_BYTES + 64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if witness(&fingerprint, &native, body.as_bytes()) != seal {
            return Err(storage("projection summary detail integrity differs"));
        }
        value.summary_preview = Some(
            serde_json::from_str(&body)
                .map_err(|_| storage("projection summary detail corrupt"))?,
        );
    }
    Ok(value)
}
