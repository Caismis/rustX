//! One immutable checkpoint document. Revision 1 is the bounded header. Subsequent
//! revisions are consecutive chunks of the exact candidate fingerprint stream.
//! No page is published independently of its activation transaction.

mod compile;
use std::io::{self, Read, Write};

use base64::{Engine, engine::general_purpose::STANDARD};
use rustx_types::context::checkpoint::CheckpointItem;
use rustx_types::context::occupancy::ContextOccupancy;
use rustx_types::context::resources::ResourceReadCut;
use rustx_types::message::types::CompactionSummaryMetadata;
use serde::{Deserialize, Serialize, de};

use super::{
    CheckpointCandidate, CheckpointId, Connection, ConversationId, ConversationStoreError, Digest,
    FixedStatements, LedgerFrontier, OptionalExtension, Sha256, Transaction, admitted_fingerprint,
    decode, encode, invalid, params, sqlite_error, storage,
};
use crate::records::documents::{append_document_revision, create_document_base};

// Include the JSON quotes and Base64 expansion in the physical 64 KiB limit.
const PAGE_BYTES: usize = (64 * 1024 - 2) / 4 * 3;
pub(super) const fn largest_page_bytes(body: usize) -> usize {
    let raw = if body < PAGE_BYTES { body } else { PAGE_BYTES };
    raw.div_ceil(3) * 4 + 2
}
const CONTROL_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Header {
    checkpoint_id: CheckpointId,
    pub(super) expected_head: Option<CheckpointId>,
    pub(super) read_cut: ResourceReadCut,
    pub(super) base_frontier: LedgerFrontier,
    items: usize,
    pub(super) bytes: usize,
    pub(super) pages: usize,
}

#[derive(Serialize)]
struct Document<'a> {
    candidate: &'a Header,
    fingerprint: &'a str,
    occupancy: Option<&'a ContextOccupancy>,
}

pub(super) fn store(
    transaction: &Transaction<'_>,
    scope: &ConversationId,
    candidate: &CheckpointCandidate,
    bytes: usize,
    fingerprint: &str,
    occupancy: Option<&ContextOccupancy>,
) -> Result<(), ConversationStoreError> {
    let header = Header {
        checkpoint_id: candidate.checkpoint_id.clone(),
        expected_head: candidate.expected_head.clone(),
        read_cut: candidate.read_cut.clone(),
        base_frontier: candidate.base_frontier,
        items: candidate.items.len(),
        bytes,
        pages: bytes.div_ceil(PAGE_BYTES),
    };
    let document = Document {
        candidate: &header,
        fingerprint,
        occupancy,
    };
    crate::context_resources::bounded_encoded_len(&document, CONTROL_BYTES)?;
    let position = transaction
        .query_row_cached("SELECT coalesce(max(id),0)+1 FROM entries", [], |row| {
            row.get(0)
        })
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    create_document_base(
        transaction,
        scope.as_str(),
        "checkpoint",
        candidate.checkpoint_id.as_str(),
        Some(position),
        &encode(&document, "checkpoint header")?,
    )?;
    let mut writer = PageWriter {
        transaction,
        header: &header,
        page: Vec::with_capacity(PAGE_BYTES),
        written: 0,
        hash: Sha256::new(),
    };
    serde_json::to_writer(&mut writer, candidate).map_err(|error| storage(error.to_string()))?;
    writer.finish_page()?;
    if writer.written != bytes || format!("{:x}", writer.hash.finalize()) != fingerprint {
        return Err(invalid("checkpoint changed during page construction"));
    }
    Ok(())
}

struct PageWriter<'a, 'db> {
    transaction: &'a Transaction<'db>,
    header: &'a Header,
    page: Vec<u8>,
    written: usize,
    hash: Sha256,
}

impl PageWriter<'_, '_> {
    fn finish_page(&mut self) -> Result<(), ConversationStoreError> {
        if self.page.is_empty() {
            return Ok(());
        }
        // Revisions contain valid JSON. Base64 permits splitting inside any UTF-8 scalar.
        let content = format!("\"{}\"", STANDARD.encode(&self.page));
        let seq = append_document_revision(
            self.transaction,
            self.header.read_cut.conversation_id.as_str(),
            "checkpoint",
            self.header.checkpoint_id.as_str(),
            &content,
        )?;
        if seq != (self.written / PAGE_BYTES) as u64 + 2 {
            return Err(invalid("checkpoint page sequence changed"));
        }
        self.hash.update(&self.page);
        self.written += self.page.len();
        self.page.clear();
        Ok(())
    }
}

impl Write for PageWriter<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = bytes.len().min(PAGE_BYTES - self.page.len());
        self.page.extend_from_slice(&bytes[..count]);
        if self.page.len() == PAGE_BYTES {
            self.finish_page()
                .map_err(|error| io::Error::other(error.to_string()))?;
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Stored {
    document_id: i64,
    pub(super) header: Header,
    pub(super) fingerprint: String,
    pub(super) occupancy: Option<ContextOccupancy>,
    pub(super) published: bool,
}

pub(super) fn open(
    connection: &Connection,
    id: &CheckpointId,
) -> Result<Stored, ConversationStoreError> {
    let row = connection.query_row_cached(
        "SELECT document_id, last_revision,
            CASE WHEN typeof(candidate_fingerprint)='text' AND octet_length(candidate_fingerprint)=64
                 AND length(candidate_fingerprint)=64 AND candidate_fingerprint NOT GLOB '*[^0-9a-f]*'
                 THEN candidate_fingerprint END,
            CASE WHEN octet_length(candidate_json)<=?2 THEN candidate_json END,
            CASE WHEN octet_length(occupancy_json)<=?2 THEN occupancy_json END,
            rustx_conversation(),
            NOT EXISTS(SELECT 1 FROM document_revisions r WHERE r.document_id=c.document_id AND r.seq<1)
            AND NOT EXISTS(SELECT 1 FROM document_revisions r WHERE r.document_id=c.document_id AND r.seq>c.last_revision),
            EXISTS(SELECT 1 FROM entries e WHERE e.id=c.position AND e.context=3
                   AND e.conversation_id=c.scope AND e.record->>'$.activation.checkpoint_id'=c.checkpoint_id
                   AND (CASE WHEN e.wire_sequence IS NULL THEN e.record->>'$.installed_fingerprint'
                        ELSE e.record->>'$.operation_fingerprint' END)=c.candidate_fingerprint)
         FROM checkpoint_documents c WHERE checkpoint_id=?1 AND control_bytes<=?2",
        params![id.as_str(), CONTROL_BYTES],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, usize>(1)?, admitted_fingerprint(row, 2)?,
            row.get::<_, Option<String>>(3)?, row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?, row.get::<_, bool>(6)?, row.get::<_, bool>(7)?)),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?
        .ok_or_else(|| invalid(format!("missing checkpoint {id}")))?;
    let (document_id, revision, fingerprint, json, occupancy, scope, exact, published) = row;
    let fingerprint =
        fingerprint.ok_or_else(|| invalid("invalid checkpoint fingerprint encoding"))?;
    let header: Header = decode(
        &json.ok_or_else(|| invalid("oversized checkpoint header"))?,
        "checkpoint header",
    )?;
    if header.checkpoint_id != *id
        || header.read_cut.conversation_id.as_str() != scope
        || header.base_frontier > header.read_cut.ledger
        || header.bytes == 0
        || header.pages != header.bytes.div_ceil(PAGE_BYTES)
        || header.pages + 1 != revision
        || u32::try_from(header.items).is_err()
        || !exact
    {
        return Err(invalid("invalid checkpoint page manifest"));
    }
    Ok(Stored {
        document_id,
        header,
        fingerprint,
        published,
        occupancy: decode(
            &occupancy.ok_or_else(|| invalid("oversized checkpoint occupancy"))?,
            "checkpoint occupancy",
        )?,
    })
}

struct PageReader<'a> {
    connection: &'a Connection,
    stored: &'a Stored,
    page: io::Cursor<Vec<u8>>,
    loaded: usize,
    hash: Sha256,
}

impl Read for PageReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let header = &self.stored.header;
        if self.page.position() == self.page.get_ref().len() as u64 && self.loaded < header.bytes {
            let size = PAGE_BYTES.min(header.bytes - self.loaded);
            let content: String = self
                .connection
                .query_row_cached(
                    "SELECT content FROM document_revisions
                 WHERE document_id=?1 AND seq=?2 AND version=seq AND form='delta'
                   AND scope=rustx_conversation_row() AND kind='checkpoint' AND key=?3
                   AND position IS NULL AND octet_length(content)=?4",
                    params![
                        self.stored.document_id,
                        self.loaded / PAGE_BYTES + 2,
                        header.checkpoint_id.as_str(),
                        largest_page_bytes(size)
                    ],
                    |row| row.get(0),
                )
                .map_err(|error| io::Error::other(error.to_string()))?;
            let encoded = content
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(|| io::Error::other("invalid checkpoint page encoding"))?;
            let page = STANDARD.decode(encoded).map_err(io::Error::other)?;
            if page.len() != size {
                return Err(io::Error::other("invalid checkpoint page size"));
            }
            self.hash.update(&page);
            self.loaded += size;
            self.page = io::Cursor::new(page);
        }
        self.page.read(buf)
    }
}

impl Stored {
    fn read<T: de::DeserializeOwned>(
        &self,
        connection: &Connection,
    ) -> Result<T, ConversationStoreError> {
        self.read_with(connection, |reader| serde_json::from_reader(reader))
    }
    fn read_with<T>(
        &self,
        connection: &Connection,
        decode: impl FnOnce(io::BufReader<&mut PageReader<'_>>) -> serde_json::Result<T>,
    ) -> Result<T, ConversationStoreError> {
        let mut reader = PageReader {
            connection,
            stored: self,
            page: io::Cursor::default(),
            loaded: 0,
            hash: Sha256::new(),
        };
        let value = decode(io::BufReader::new(&mut reader))
            .map_err(|error| invalid(format!("invalid checkpoint pages: {error}")))?;
        if !self.published
            || reader.loaded != self.header.bytes
            || format!("{:x}", reader.hash.finalize()) != self.fingerprint
        {
            return Err(invalid("checkpoint page digest mismatch"));
        }
        Ok(value)
    }

    fn check(
        &self,
        id: &CheckpointId,
        expected_head: Option<&CheckpointId>,
        cut: &ResourceReadCut,
        base: LedgerFrontier,
        items: usize,
    ) -> Result<(), ConversationStoreError> {
        if id != &self.header.checkpoint_id
            || expected_head != self.header.expected_head.as_ref()
            || cut != &self.header.read_cut
            || base != self.header.base_frontier
            || items != self.header.items
        {
            return Err(invalid("checkpoint content disagrees with its header"));
        }
        Ok(())
    }

    pub(super) fn candidate(
        &self,
        connection: &Connection,
    ) -> Result<CheckpointCandidate, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        super::CANDIDATE_DECODES.with(|n| n.set(n.get() + 1));
        let value: CheckpointCandidate = self.read(connection)?;
        self.check(
            &value.checkpoint_id,
            value.expected_head.as_ref(),
            &value.read_cut,
            value.base_frontier,
            value.items.len(),
        )?;
        value.validate_budget()?;
        if value.fingerprint() != self.fingerprint {
            return Err(invalid("corrupted checkpoint content"));
        }
        Ok(value)
    }

    pub(super) fn inspect<const N: usize>(
        &self,
        connection: &Connection,
    ) -> Result<Inspection<N>, ConversationStoreError> {
        let value: Inspection<N> = self.read(connection)?;
        self.check(
            &value.checkpoint_id,
            value.expected_head.as_ref(),
            &value.read_cut,
            value.base_frontier,
            value.items.total,
        )?;
        Ok(value)
    }
}

/// Provenance and trace inspect the same authenticated stream. Skip retired
/// bodies without allocating them, even if the caller needs trailing metadata.
#[derive(Deserialize)]
pub(super) struct Inspection<const N: usize> {
    checkpoint_id: CheckpointId,
    pub(super) expected_head: Option<CheckpointId>,
    pub(super) read_cut: ResourceReadCut,
    pub(super) base_frontier: LedgerFrontier,
    pub(super) items: Prefix<N>,
    pub(super) summary_metadata: Option<CompactionSummaryMetadata>,
}

pub(super) struct Prefix<const N: usize> {
    pub(super) items: Vec<CheckpointItem>,
    pub(super) total: usize,
}

impl<'de, const N: usize> Deserialize<'de> for Prefix<N> {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<const N: usize>;
        impl<'de, const N: usize> de::Visitor<'de> for Visitor<N> {
            type Value = Prefix<N>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("checkpoint item sequence")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while items.len() < N {
                    let Some(item) = seq.next_element()? else {
                        return Ok(Prefix {
                            total: items.len(),
                            items,
                        });
                    };
                    items.push(item);
                }
                let mut total = items.len();
                while seq.next_element::<de::IgnoredAny>()?.is_some() {
                    total += 1;
                }
                Ok(Prefix { items, total })
            }
        }
        deserializer.deserialize_seq(Visitor::<N>)
    }
}
