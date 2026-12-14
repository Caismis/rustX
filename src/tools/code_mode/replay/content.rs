//! Large receipts share the occurrence's revision stream and lifetime.
//! A reference points backwards from its Ready row, never into another call.
use super::{Record, Reply, RequestId, Stop, control, divergence};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

const CHUNK: usize = crate::observation::content::CONTENT_READ_MAX_BYTES as usize;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) enum Receipt {
    Inline(Reply),
    ContentRef {
        chunks: u64,
        bytes: u64,
        digest: [u8; 32],
    },
}

pub(super) fn encode(id: RequestId, reply: &Reply) -> Result<Vec<String>, Stop> {
    let json = serde_json::to_string(reply).map_err(control)?;
    let mut rows = Vec::new();
    let receipt = if json.len() <= CHUNK {
        Receipt::Inline(reply.clone())
    } else {
        let mut remaining = json.as_str();
        while !remaining.is_empty() {
            let (chunk, tail) = remaining.split_at(remaining.floor_char_boundary(CHUNK));
            rows.push(serde_json::to_string(&Record::Chunk(chunk.into())).map_err(control)?);
            remaining = tail;
        }
        Receipt::ContentRef {
            chunks: rows.len() as u64,
            bytes: json.len() as u64,
            digest: Sha256::digest(json.as_bytes()).into(),
        }
    };
    rows.push(serde_json::to_string(&Record::Ready(id, receipt)).map_err(control)?);
    Ok(rows)
}

struct Reader<F> {
    fetch: F,
    revisions: std::ops::Range<u64>,
    current: Cursor<Vec<u8>>,
    digest: Sha256,
    bytes: u64,
    failure: Option<Stop>,
}

impl<F: FnMut(u64) -> Result<String, Stop>> Read for Reader<F> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.current.position() == self.current.get_ref().len() as u64 {
            let Some(index) = self.revisions.next() else {
                return Ok(0);
            };
            let value = (self.fetch)(index)
                .and_then(|row| match serde_json::from_str(&row).map_err(control)? {
                    Record::Chunk(value) if !value.is_empty() && value.len() <= CHUNK => Ok(value),
                    _ => Err(divergence()),
                })
                .map_err(|stop| {
                    self.failure = Some(stop);
                    std::io::Error::other("invalid script content reference")
                })?;
            self.bytes += value.len() as u64;
            self.digest.update(value.as_bytes());
            self.current = Cursor::new(value.into_bytes());
        }
        self.current.read(buffer)
    }
}

impl Receipt {
    pub(super) fn resolve(
        self,
        seq: u64,
        fetch: impl FnMut(u64) -> Result<String, Stop>,
    ) -> Result<Reply, Stop> {
        let (chunks, bytes, digest) = match self {
            Self::Inline(reply) => return Ok(reply),
            Self::ContentRef {
                chunks,
                bytes,
                digest,
            } => (chunks, bytes, digest),
        };
        let mut reader = Reader {
            fetch,
            revisions: seq.checked_sub(chunks).ok_or_else(divergence)?..seq,
            current: Cursor::default(),
            digest: Sha256::new(),
            bytes: 0,
            failure: None,
        };
        let reply = serde_json::from_reader(&mut reader);
        if let Some(stop) = reader.failure {
            return Err(stop);
        }
        if reader.bytes != bytes || <[u8; 32]>::from(reader.digest.finalize()) != digest {
            return Err(divergence());
        }
        reply.map_err(|_| divergence())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunked_reply_rejects_missing_reordered_and_modified_content() {
        let reply = Reply::Fulfilled {
            value: serde_json::json!({"payload":"汉🦀".repeat(CHUNK), "tail":null}),
        };
        let Ok(mut rows) = encode(3, &reply) else {
            panic!("encode test receipt")
        };
        let Record::Ready(3, receipt) = serde_json::from_str(&rows.pop().unwrap()).unwrap() else {
            panic!("receipt")
        };
        let seq = rows.len() as u64 + 1;
        let read = |index: u64| {
            rows.get(usize::try_from(index - 1).unwrap())
                .cloned()
                .ok_or_else(divergence)
        };
        let resolve = |get: fn(u64) -> u64| {
            let receipt = receipt.clone();
            receipt.resolve(seq, |i| read(get(i)))
        };
        assert_eq!(resolve(|i| i).ok(), Some(reply.clone()));
        assert!(resolve(|i| i + 1).is_err());
        assert!(
            resolve(|i| if i == 1 {
                2
            } else if i == 2 {
                1
            } else {
                i
            })
            .is_err()
        );
        assert!(
            receipt
                .resolve(seq, |i| Ok(read(i)?.replace('汉', "a")))
                .is_err()
        );
    }
}
