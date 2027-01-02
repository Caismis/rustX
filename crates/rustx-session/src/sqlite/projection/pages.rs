mod compile;
use std::io::{self, Read, Write};

use rustx_model::context::checkpoint::CheckpointItem;
use rustx_model::context::resources::ResourceReadCut;
use rustx_transcript::context::occupancy::ContextOccupancy;
use rustx_transcript::message::types::CompactionSummaryMetadata;
use serde::{Deserialize, Serialize, de};

use super::{
    CheckpointCandidate, CheckpointId, Connection, ConversationId, Digest, FixedStatements,
    LedgerFrontier, OptionalExtension, Sha256, StoreError, Transaction, admitted_fingerprint,
    decode, encode, invalid, params, sqlite_error, storage,
};
use crate::records::documents::create_document_base;

pub(super) const PAGE_BYTES: usize = 64 * 1024;
pub(super) fn largest_page_bytes(body: usize) -> usize {
    body.min(PAGE_BYTES)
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
    position: u64,
    candidate: &CheckpointCandidate,
    bytes: usize,
    fingerprint: &str,
    occupancy: Option<&ContextOccupancy>,
) -> Result<(), StoreError> {
    let header = Header {
        checkpoint_id: candidate.checkpoint_id.clone(),
        expected_head: candidate.expected_head.clone(),
        read_cut: candidate.read_cut.clone(),
        base_frontier: candidate.base_frontier,
        items: candidate.items.len(),
        bytes,
    };
    let document = Document {
        candidate: &header,
        fingerprint,
        occupancy,
    };
    crate::context_resources::bounded_encoded_len(&document, CONTROL_BYTES)?;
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
    fn finish_page(&mut self) -> Result<(), StoreError> {
        if self.page.is_empty() {
            return Ok(());
        }
        self.transaction.execute_cached(
            "INSERT INTO checkpoint_pages(scope,key,seq,data) VALUES(rustx_conversation_row(),?1,?2,?3)",
            params![self.header.checkpoint_id.as_str(), self.written / PAGE_BYTES + 1, &self.page],
        ).map_err(|e| sqlite_error(&e, "write checkpoint page"))?;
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
    pub(super) header: Header,
    pub(super) fingerprint: String,
    pub(super) occupancy: Option<ContextOccupancy>,
    pub(super) published: bool,
}

pub(super) fn open(connection: &Connection, id: &CheckpointId) -> Result<Stored, StoreError> {
    let row = connection.query_row_cached(
        "SELECT CASE WHEN typeof(candidate_fingerprint)='text' AND octet_length(candidate_fingerprint)=64
                 AND length(candidate_fingerprint)=64 AND candidate_fingerprint NOT GLOB '*[^0-9a-f]*'
                 THEN candidate_fingerprint END,
            candidate_json, occupancy_json, rustx_conversation(),
            EXISTS(SELECT 1 FROM entries e WHERE e.id=c.position AND e.context=3
                   AND e.conversation_id=c.scope AND e.record->>'$.activation.checkpoint_id'=c.checkpoint_id
                   AND (CASE WHEN e.wire_sequence IS NULL THEN e.record->>'$.installed_fingerprint'
                        ELSE e.record->>'$.operation_fingerprint' END)=c.candidate_fingerprint)
         FROM checkpoint_documents c WHERE checkpoint_id=?1 AND control_bytes<=?2",
        params![id.as_str(), CONTROL_BYTES],
        |row| Ok((admitted_fingerprint(row, 0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, bool>(4)?)),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?
        .ok_or_else(|| invalid(format!("missing checkpoint {id}")))?;
    let (fingerprint, json, occupancy, scope, published) = row;
    let fingerprint =
        fingerprint.ok_or_else(|| invalid("invalid checkpoint fingerprint encoding"))?;
    let header: Header = decode(&json, "checkpoint header")?;
    if header.checkpoint_id != *id
        || header.read_cut.conversation_id.as_str() != scope
        || header.base_frontier > header.read_cut.ledger
        || header.bytes == 0
        || u32::try_from(header.items).is_err()
    {
        return Err(invalid("invalid checkpoint page manifest"));
    }
    Ok(Stored {
        header,
        fingerprint,
        published,
        occupancy: decode(&occupancy, "checkpoint occupancy")?,
    })
}

struct PageReader<'a> {
    rows: rusqlite::Rows<'a>,
    bytes: usize,
    page: io::Cursor<Vec<u8>>,
    loaded: usize,
    hash: Sha256,
}

impl Read for PageReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.page.position() == self.page.get_ref().len() as u64 && self.loaded < self.bytes {
            let size = PAGE_BYTES.min(self.bytes - self.loaded);
            let row = self
                .rows
                .next()
                .map_err(io::Error::other)?
                .ok_or_else(|| io::Error::other("missing checkpoint page"))?;
            if row.get::<_, usize>(0).map_err(io::Error::other)? != self.loaded / PAGE_BYTES + 1 {
                return Err(io::Error::other("checkpoint page out of sequence"));
            }
            let page = row
                .get_ref(1)
                .map_err(io::Error::other)?
                .as_blob()
                .map_err(io::Error::other)?;
            if page.len() != size {
                return Err(io::Error::other("invalid checkpoint page size"));
            }
            self.hash.update(page);
            self.loaded += size;
            self.page = io::Cursor::new(page.to_vec());
        }
        self.page.read(buf)
    }
}

impl Stored {
    fn read<T: de::DeserializeOwned>(&self, connection: &Connection) -> Result<T, StoreError> {
        self.read_with(connection, |reader| serde_json::from_reader(reader))
    }
    fn read_with<T>(
        &self,
        connection: &Connection,
        decode: impl FnOnce(io::BufReader<&mut PageReader<'_>>) -> serde_json::Result<T>,
    ) -> Result<T, StoreError> {
        let mut statement = connection
            .prepare_cached(
                "SELECT seq, CASE WHEN length(data)<=?2 THEN data END FROM checkpoint_pages
             WHERE scope=rustx_conversation_row() AND key=?1 ORDER BY seq",
            )
            .map_err(|error| sqlite_error(&error, "prepare checkpoint pages"))?;
        let rows = statement
            .query(params![self.header.checkpoint_id.as_str(), PAGE_BYTES])
            .map_err(|error| sqlite_error(&error, "read checkpoint pages"))?;
        let mut reader = PageReader {
            rows,
            bytes: self.header.bytes,
            page: io::Cursor::default(),
            loaded: 0,
            hash: Sha256::new(),
        };
        let value = decode(io::BufReader::new(&mut reader))
            .map_err(|error| invalid(format!("invalid checkpoint pages: {error}")))?;
        if !self.published
            || reader.loaded != self.header.bytes
            || reader
                .rows
                .next()
                .map_err(|error| sqlite_error(&error, "finish checkpoint pages"))?
                .is_some()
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
    ) -> Result<(), StoreError> {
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
    ) -> Result<CheckpointCandidate, StoreError> {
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
    ) -> Result<Inspection<N>, StoreError> {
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
