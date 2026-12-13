//! Each direction has one writer. A logical JSON message occupies contiguous
//! length-prefixed records, including when an argument, snapshot, complete
//! reply, output or terminal overlay spans many records. Only the VM's bridge
//! memory reservation bounds reassembly. Never deliver a prefix as a value.

use std::io::{self, Read, Write};

use rustx_execution_protocol::transport::{
    decode_record_body, encode_record, read_optional_record,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{EncodedFrame, HostMessage, MAX_RAW_CHUNK_BYTES, VM_HEAP_BYTES, WorkerMessage};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Chunk<T> {
    offset: usize,
    data: T,
    last: bool,
}

pub struct EncodedMessage {
    body: String,
    offset: usize,
}

impl EncodedMessage {
    fn new(message: &impl Serialize) -> io::Result<Self> {
        let bytes = rustx_bounded_json::encode_capped_bytes(message, VM_HEAP_BYTES)
            .map_err(|_| invalid("program result too large for the worker bridge memory budget"))?;
        let body = String::from_utf8(bytes).map_err(|_| invalid("invalid message encoding"))?;
        Ok(Self { body, offset: 0 })
    }

    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.body.len()
    }

    pub fn write_to(self, writer: &mut impl Write) -> io::Result<()> {
        for frame in self {
            frame?.write_to(writer)?;
        }
        Ok(())
    }
}

impl Iterator for EncodedMessage {
    type Item = io::Result<EncodedFrame>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset == self.body.len() {
            return None;
        }
        let end = self
            .body
            .floor_char_boundary(self.offset + MAX_RAW_CHUNK_BYTES);
        let frame = encode_record(&Chunk {
            offset: self.offset,
            data: &self.body[self.offset..end],
            last: end == self.body.len(),
        });
        self.offset = end;
        Some(frame)
    }
}

pub fn encode_host(message: &HostMessage) -> io::Result<EncodedMessage> {
    EncodedMessage::new(message)
}

pub fn encode_worker(message: &WorkerMessage) -> io::Result<EncodedMessage> {
    EncodedMessage::new(message)
}

#[derive(Default)]
pub struct Decoder {
    body: String,
}

impl Decoder {
    /// Consumes a record body after the transport has validated its length prefix.
    pub fn push<T: DeserializeOwned>(&mut self, frame: &[u8]) -> io::Result<Option<T>> {
        self.append(&decode_record_body(frame)?)
    }

    fn append<T: DeserializeOwned>(&mut self, chunk: &Chunk<String>) -> io::Result<Option<T>> {
        if chunk.offset != self.body.len() || !(1..=MAX_RAW_CHUNK_BYTES).contains(&chunk.data.len())
        {
            return Err(invalid("invalid Code Mode chunk sequence"));
        }
        if chunk.data.len() > VM_HEAP_BYTES - self.body.len() {
            return Err(invalid(
                "program result too large for the worker bridge memory budget",
            ));
        }
        self.body.push_str(&chunk.data);
        if !chunk.last {
            return Ok(None);
        }
        let body = std::mem::take(&mut self.body);
        serde_json::from_str(&body)
            .map(Some)
            .map_err(|_| invalid("invalid Code Mode message"))
    }
}

fn read_message<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<Option<T>> {
    let mut decoder = Decoder::default();
    while let Some(chunk) = read_optional_record(reader)? {
        if let Some(message) = decoder.append(&chunk)? {
            return Ok(Some(message));
        }
    }
    if decoder.body.is_empty() {
        Ok(None)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

pub fn read_host(reader: &mut impl Read) -> io::Result<Option<HostMessage>> {
    read_message(reader)
}

pub fn read_worker(reader: &mut impl Read) -> io::Result<Option<WorkerMessage>> {
    read_message(reader)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
