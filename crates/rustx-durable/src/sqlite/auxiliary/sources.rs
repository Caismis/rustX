//! A Summary Call owns one immutable document. Each revision is one range page.
use super::{
    AuxiliaryCallId, AuxiliaryCallStart, AuxiliaryInputEvidence, Connection, ConversationId,
    ConversationStoreError, SqliteConversationStore, Transaction, decode, storage,
};
use crate::records::documents::{append_document_revision, create_document_base};
use rustx_types::model::auxiliary::{AuxiliarySourceManifest, AuxiliarySourceRange};
use sha2::{Digest, Sha256};

const KIND: &str = "summary_sources";
const PAGE_BYTES: usize = 8192;

fn invalid() -> ConversationStoreError {
    ConversationStoreError::InvalidReference("Summary source pages disagree with CallStart".into())
}

pub(super) fn validate(
    start: &AuxiliaryCallStart,
    ranges: &[AuxiliarySourceRange],
) -> Result<(), ConversationStoreError> {
    let expected = match &start.input {
        AuxiliaryInputEvidence::Compaction {
            source_manifest, ..
        } => source_manifest.as_ref(),
        _ => None,
    };
    if !ranges.is_empty() {
        crate::auxiliary::validate_compaction_ranges(ranges)?;
    }
    if expected != AuxiliarySourceManifest::new(ranges).as_ref() {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn publish(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    start: &AuxiliaryCallStart,
    ranges: &[AuxiliarySourceRange],
) -> Result<(), ConversationStoreError> {
    if ranges.is_empty() {
        return Ok(());
    }
    let key = start.call_id.as_str();
    for (index, page) in ranges
        .chunks(AuxiliarySourceManifest::PAGE_SIZE)
        .enumerate()
    {
        let text = crate::sqlite::encode(&page, "Summary source page")?;
        if index == 0 {
            create_document_base(tx, conversation.as_str(), KIND, key, None, &text)?;
        } else {
            append_document_revision(tx, conversation.as_str(), KIND, key, &text)?;
        }
    }
    Ok(())
}

pub(super) fn verify(
    connection: &Connection,
    start: &AuxiliaryCallStart,
) -> Result<(), ConversationStoreError> {
    if let AuxiliaryInputEvidence::Compaction {
        source_manifest: Some(manifest),
        ..
    } = &start.input
    {
        visit(connection, &start.call_id, manifest, |_| {})?;
    }
    Ok(())
}

fn visit(
    connection: &Connection,
    call: &AuxiliaryCallId,
    manifest: &AuxiliarySourceManifest,
    mut consume: impl FnMut(&[AuxiliarySourceRange]),
) -> Result<(), ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT seq, CASE WHEN octet_length(content)<=?3
            AND scope=rustx_conversation_row() AND kind=?1 AND key=?2 AND version=seq
            AND form=CASE WHEN seq=1 THEN 'base' ELSE 'delta' END THEN content END
         FROM document_revisions WHERE document_id=(SELECT id FROM documents
           WHERE kind=?1 AND scope_kind='conversation' AND owner_id=rustx_conversation_row()
             AND family=0 AND key_value=?2 AND retired_at IS NULL)
         ORDER BY seq",
        )
        .map_err(|e| storage(e.to_string()))?;
    let rows = statement
        .query_map(rusqlite::params![KIND, call.as_str(), PAGE_BYTES], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|e| storage(e.to_string()))?;
    let mut hash = Sha256::new();
    let mut last: Option<AuxiliarySourceRange> = None;
    for (index, row) in rows.enumerate() {
        let (seq, text) = row.map_err(|e| storage(e.to_string()))?;
        let text = text.ok_or_else(invalid)?;
        let page: Vec<AuxiliarySourceRange> = decode(&text, "Summary source page")?;
        crate::auxiliary::validate_compaction_ranges(&page)?;
        if seq != index + 1
            || page.len() > AuxiliarySourceManifest::PAGE_SIZE
            || match &last {
                None => page[0] != manifest.first,
                Some(prior) => {
                    prior.projection_index.checked_add(1) != Some(page[0].projection_index)
                        || page[0].byte_start != 0
                }
            }
        {
            return Err(invalid());
        }
        hash.update(text.as_bytes());
        last = page.last().cloned();
        consume(&page);
    }
    if last.as_ref() != Some(&manifest.last)
        || format!("{:x}", hash.finalize()) != manifest.digest.as_str()
    {
        return Err(invalid());
    }
    Ok(())
}

impl SqliteConversationStore {
    /// Replay verified pages in projection order without collecting the manifest.
    /// The callback runs inside the read transaction and must not reenter the store.
    ///
    /// # Errors
    /// Rejects unknown Calls, reductions, and missing or corrupt source pages.
    pub fn visit_summary_sources(
        &self,
        call: &AuxiliaryCallId,
        consume: impl FnMut(&[AuxiliarySourceRange]),
    ) -> Result<(), ConversationStoreError> {
        self.read_transaction(|tx| {
            let audit = super::call_audit_at_tx(
                tx,
                &self.conversation_id,
                call,
                super::AuxiliaryAuditCut {
                    journal: super::journal_prefix(tx)?,
                },
            )?
            .ok_or_else(invalid)?;
            let AuxiliaryInputEvidence::Compaction {
                source_manifest: Some(manifest),
                ..
            } = audit.input
            else {
                return Err(invalid());
            };
            visit(tx, call, &manifest, consume)
        })
    }
}
