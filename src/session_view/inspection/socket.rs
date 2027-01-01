//! Bounded request/reply framing on the child inspection socket.
use serde::Serialize;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};

use super::Inspection;

use crate::session_view::types::InspectionQuery;

/// The maximum size in bytes of one JSONL protocol record.
///
/// The same record limit applies in both directions. It bounds the JSON payload
/// of one record: the terminating LF is not counted, and a trailing CR is
/// counted when CRLF was used on input.
///
/// An inbound record that reaches the limit before its LF is session-fatal
/// immediately — the transport does not keep buffering, does not discard
/// through a later LF, and never partially applies a inspection
/// request. An outbound record that would exceed the limit is never
/// truncated and never split across records; the session terminates with
/// [`InspectionError::OutboundRecordTooLarge`].
pub const INSPECTION_MAX_RECORD_BYTES: usize = 1_048_576;

/// The fixed size of the transport's input read chunk.
///
/// The reader's internal chunk never grows: records are accumulated out of
/// this fixed chunk into a record buffer that is itself bounded by
/// [`INSPECTION_MAX_RECORD_BYTES`].
pub const INSPECTION_READ_CHUNK_BYTES: usize = 8 * 1024;

/// Why one inspection JSONL session ended normally.
///
/// A normal end is peer transport closure. It detaches the attachment and
/// nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectionEnd {
    /// The input stream reached EOF at a record boundary: clean transport
    /// input closure.
    InputEof,
    /// The output stream reported [`std::io::ErrorKind::BrokenPipe`]: clean
    /// peer transport loss. The session stops without retrying and without
    /// spinning.
    OutputBrokenPipe,
}

impl core::fmt::Display for InspectionEnd {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InputEof => f.write_str("the client closed the transport input stream"),
            Self::OutputBrokenPipe => f.write_str("the client closed the transport output stream"),
        }
    }
}

/// A framing failure of one inbound JSONL record.
///
/// Every variant is transport-fatal and semantically inert: the offending
/// record never reaches the semantic endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramingError {
    /// The record reached the record limit before its terminating LF.
    RecordTooLarge {
        /// The transport record limit in bytes.
        limit: usize,
    },
    /// The input stream ended with a partial record buffered (no
    /// terminating LF).
    TruncatedRecord {
        /// The number of buffered bytes of the truncated record.
        bytes: usize,
    },
    /// A complete in-bound-size record did not deserialize to the exact
    /// inspection request type.
    MalformedRecord {
        /// The decoder's human-readable detail.
        message: String,
    },
}

impl core::fmt::Display for FramingError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::RecordTooLarge { limit } => {
                write!(
                    f,
                    "an inbound record exceeded the {limit}-byte record limit"
                )
            }
            Self::TruncatedRecord { bytes } => write!(
                f,
                "the input stream ended with a {bytes}-byte record that has no terminating newline"
            ),
            Self::MalformedRecord { message } => {
                write!(
                    f,
                    "an inbound record is not a valid inspection request: {message}"
                )
            }
        }
    }
}

impl std::error::Error for FramingError {}

/// A transport-local failure of one inspection JSONL session.
///
/// These are deliberately distinct from
/// [`ViewError`](super::super::types::ViewError): a
/// transport failure is never a semantic protocol error, is never written
/// to the wire, and never appears in an inspection response.
#[derive(Debug)]
pub enum InspectionError {
    /// The inbound byte stream violated the framing contract.
    Framing(FramingError),
    /// Reading the input stream failed.
    InputIo(std::io::Error),
    /// Writing the output stream failed for a reason other than a broken
    /// pipe. The session never retries a write that could have partially
    /// reached the peer.
    OutputIo(std::io::Error),
    /// One outbound protocol record would exceed the transport record
    /// limit. Serialization is refused mid-way, so the oversized record is
    /// never fully built, never truncated, and never split.
    OutboundRecordTooLarge {
        /// The transport record limit in bytes.
        limit: usize,
    },
}

impl core::fmt::Display for InspectionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Framing(error) => write!(f, "inspection framing error: {error}"),
            Self::InputIo(error) => write!(f, "inspection input failed: {error}"),
            Self::OutputIo(error) => write!(f, "inspection output failed: {error}"),
            Self::OutboundRecordTooLarge { limit } => write!(
                f,
                "an outbound record exceeded the {limit}-byte record limit"
            ),
        }
    }
}

impl std::error::Error for InspectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Framing(error) => Some(error),
            Self::InputIo(error) | Self::OutputIo(error) => Some(error),
            Self::OutboundRecordTooLarge { .. } => None,
        }
    }
}

/// Read one bounded request and write its reply before admitting another.
/// Closing either half releases the inspection attachment.
pub(crate) async fn serve_inspection<R, W>(
    endpoint: Inspection,
    reader: R,
    writer: W,
) -> Result<InspectionEnd, InspectionError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    serve(endpoint, reader, writer, INSPECTION_MAX_RECORD_BYTES).await
}

async fn serve<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    endpoint: Inspection,
    reader: R,
    writer: W,
    limit: usize,
) -> Result<InspectionEnd, InspectionError> {
    let mut input = RecordReader::new(reader, limit);
    let mut output = RecordWriter::new(writer, limit);
    while let Some(record) = input.next_record().await? {
        let reply = endpoint.answer(decode_request(&record)?).await;
        if let Some(end) = output.write_record(&reply).await? {
            return Ok(end);
        }
    }
    Ok(InspectionEnd::InputEof)
}

fn decode_request(record: &[u8]) -> Result<InspectionQuery, InspectionError> {
    serde_json::from_slice(record).map_err(|error| {
        InspectionError::Framing(FramingError::MalformedRecord {
            message: error.to_string(),
        })
    })
}

struct RecordReader<R> {
    reader: BufReader<R>,
    pending: Vec<u8>,
    limit: usize,
}

impl<R> RecordReader<R>
where
    R: AsyncRead + Unpin,
{
    fn new(reader: R, limit: usize) -> Self {
        Self {
            reader: BufReader::with_capacity(INSPECTION_READ_CHUNK_BYTES, reader),
            pending: Vec::new(),
            limit,
        }
    }

    /// Reads the next complete record, with exactly one terminal CR
    /// removed when CRLF was used.
    ///
    /// Returns `Ok(None)` at clean EOF (no partial record buffered), and a
    /// [`FramingError::TruncatedRecord`] when EOF interrupts a record.
    async fn next_record(&mut self) -> Result<Option<Vec<u8>>, InspectionError> {
        loop {
            let chunk = self
                .reader
                .fill_buf()
                .await
                .map_err(InspectionError::InputIo)?;
            if chunk.is_empty() {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                return Err(InspectionError::Framing(FramingError::TruncatedRecord {
                    bytes: self.pending.len(),
                }));
            }
            let (take, consume, complete) = match chunk.iter().position(|byte| *byte == b'\n') {
                Some(index) => (index, index + 1, true),
                None => (chunk.len(), chunk.len(), false),
            };
            if self.pending.len() + take > self.limit {
                return Err(InspectionError::Framing(FramingError::RecordTooLarge {
                    limit: self.limit,
                }));
            }
            reserve_bounded(&mut self.pending, take, self.limit);
            self.pending.extend_from_slice(&chunk[..take]);
            self.reader.consume(consume);
            if complete {
                let mut record = std::mem::take(&mut self.pending);
                // Accept CRLF by removing exactly one CR. No `trim`: other
                // whitespace is left to `serde_json`.
                if record.last() == Some(&b'\r') {
                    record.pop();
                }
                return Ok(Some(record));
            }
        }
    }
}

struct RecordWriter<W> {
    writer: W,
    buffer: Vec<u8>,
    limit: usize,
}

impl<W> RecordWriter<W>
where
    W: AsyncWrite + Unpin,
{
    fn new(writer: W, limit: usize) -> Self {
        Self {
            writer,
            buffer: Vec::new(),
            limit,
        }
    }

    async fn write_record<T>(
        &mut self,
        message: &T,
    ) -> Result<Option<InspectionEnd>, InspectionError>
    where
        T: Serialize,
    {
        self.buffer.clear();
        let mut sink = LimitedBuffer {
            buffer: &mut self.buffer,
            limit: self.limit,
            overflowed: false,
        };
        if let Err(error) = serde_json::to_writer(&mut sink, message) {
            if sink.overflowed {
                self.buffer.clear();
                return Err(InspectionError::OutboundRecordTooLarge { limit: self.limit });
            }
            // `serde_json` only fails here for a value that cannot be
            // represented; the inspection protocol types always can.
            return Err(InspectionError::OutputIo(std::io::Error::other(error)));
        }
        match self.writer.write_all(&self.buffer).await {
            Ok(()) => {}
            Err(error) => return Self::classify_output(error),
        }
        match self.writer.write_all(b"\n").await {
            Ok(()) => {}
            Err(error) => return Self::classify_output(error),
        }
        match self.writer.flush().await {
            Ok(()) => Ok(None),
            Err(error) => Self::classify_output(error),
        }
    }

    /// Classifies an output failure: a broken pipe is clean peer transport
    /// loss, everything else is a typed transport error. Neither is ever
    /// retried, because a failed write may have partially reached the peer.
    fn classify_output(error: std::io::Error) -> Result<Option<InspectionEnd>, InspectionError> {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            return Ok(Some(InspectionEnd::OutputBrokenPipe));
        }
        Err(InspectionError::OutputIo(error))
    }
}

/// A size-limited [`std::io::Write`] sink over a reused buffer.
///
/// A write that would push the buffer past the limit is refused instead of
/// performed, so the serializer stops at the bound rather than allocating
/// past it and being measured afterwards. Growth is doubling clamped to the
/// limit, so the buffer never retains more than one record's bytes and no
/// reservation larger than one record is ever requested.
struct LimitedBuffer<'a> {
    buffer: &'a mut Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl std::io::Write for LimitedBuffer<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let required = self.buffer.len() + buf.len();
        if required > self.limit {
            self.overflowed = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "the outbound record exceeds the transport record limit",
            ));
        }
        reserve_bounded(self.buffer, buf.len(), self.limit);
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn reserve_bounded(buffer: &mut Vec<u8>, additional: usize, limit: usize) {
    let required = buffer.len() + additional;
    if required > buffer.capacity() {
        let target = buffer.capacity().saturating_mul(2).max(required).min(limit);
        buffer.reserve_exact(target - buffer.len());
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FramingError, INSPECTION_READ_CHUNK_BYTES, InspectionEnd, InspectionError, LimitedBuffer,
        RecordReader, RecordWriter, decode_request,
    };
    use crate::session_view::types::{InspectionQuery, RequestId};

    async fn records(input: &[u8], limit: usize) -> Result<Vec<Vec<u8>>, InspectionError> {
        let mut reader = RecordReader::new(input, limit);
        let mut out = Vec::new();
        while let Some(record) = reader.next_record().await? {
            out.push(record);
        }
        Ok(out)
    }

    #[tokio::test]
    async fn lf_delimits_records() {
        let records = records(b"{\"a\":1}\n{\"b\":2}\n", 1024)
            .await
            .expect("records");
        assert_eq!(records, vec![b"{\"a\":1}".to_vec(), b"{\"b\":2}".to_vec()]);
    }

    /// CRLF is accepted by removing exactly one terminal CR; no other
    /// whitespace is touched.
    #[tokio::test]
    async fn crlf_strips_exactly_one_carriage_return() {
        let records = records(b" {\"a\":1} \r\n\r\r\n", 1024)
            .await
            .expect("records");
        assert_eq!(records, vec![b" {\"a\":1} ".to_vec(), b"\r".to_vec()]);
    }

    #[tokio::test]
    async fn a_split_record_is_reassembled_within_the_fixed_chunk() {
        let payload = format!("{{\"text\":\"{}\"}}", "x".repeat(64 * 1024));
        let input = format!("{payload}\n");
        let mut reader = RecordReader::new(input.as_bytes(), 1024 * 1024);
        let record = reader
            .next_record()
            .await
            .expect("record")
            .expect("one record");
        assert_eq!(record, payload.as_bytes());
        assert!(
            reader.reader.buffer().len() <= INSPECTION_READ_CHUNK_BYTES,
            "the reader's internal chunk is fixed regardless of record size"
        );
        assert!(
            record.len() <= 1024 * 1024 && reader.pending.is_empty(),
            "the record accumulator retains at most one record's bytes"
        );
    }

    /// Clean EOF at a record boundary is normal closure; EOF with a partial
    /// record is an explicit framing error.
    #[tokio::test]
    async fn eof_distinguishes_boundary_from_truncation() {
        assert_eq!(
            records(b"", 1024).await.expect("clean eof"),
            [] as [std::vec::Vec<u8>; 0]
        );
        let error = records(b"{\"a\":1}", 1024)
            .await
            .expect_err("a partial record is truncated");
        assert!(matches!(
            error,
            InspectionError::Framing(FramingError::TruncatedRecord { bytes: 7 })
        ));
    }

    #[tokio::test]
    async fn the_record_limit_is_exact() {
        let at_limit = vec![b'x'; 16];
        let mut input = at_limit.clone();
        input.push(b'\n');
        assert_eq!(
            records(&input, 16).await.expect("at the limit"),
            vec![at_limit]
        );

        let mut over = vec![b'x'; 17];
        over.push(b'\n');
        let error = records(&over, 16).await.expect_err("over the limit");
        assert!(matches!(
            error,
            InspectionError::Framing(FramingError::RecordTooLarge { limit: 16 })
        ));
    }

    #[tokio::test]
    async fn an_oversized_record_never_buffers_past_the_limit() {
        let input = vec![b'x'; 4096];
        let mut reader = RecordReader::new(input.as_slice(), 64);
        let error = reader.next_record().await.expect_err("over the limit");
        assert!(matches!(
            error,
            InspectionError::Framing(FramingError::RecordTooLarge { limit: 64 })
        ));
        assert!(reader.pending.len() <= 64);
    }

    #[tokio::test]
    async fn physical_newlines_terminate_records_and_escaped_ones_do_not() {
        let frames = records(b"{\"text\":\"a\\nb\"}\n{\n}\n", 1024)
            .await
            .unwrap();
        assert_eq!(frames, [br#"{"text":"a\nb"}"#.as_slice(), b"{", b"}"]);
        let error = decode_request(&frames[1]).expect_err("a multiline fragment is not a request");
        assert!(matches!(
            error,
            InspectionError::Framing(FramingError::MalformedRecord { .. })
        ));
    }

    #[test]
    fn invalid_records_never_decode() {
        for record in [
            &b""[..],
            &b"   "[..],
            &b"not json"[..],
            &br#"{"method":"future_method","id":1}"#[..],
            &br#"{"method":"snapshot_get","id":1}"#[..],
            &br#"{"method":"checkpoint_get","id":1,"extra":true}"#[..],
            &br#"{"method":"initialize","id":"one","protocol_version":6}"#[..],
            &br"[]"[..],
        ] {
            assert!(
                matches!(
                    decode_request(record),
                    Err(InspectionError::Framing(
                        FramingError::MalformedRecord { .. }
                    ))
                ),
                "record {:?} must not decode",
                String::from_utf8_lossy(record)
            );
        }
        assert_eq!(
            decode_request(br#"{"method":"checkpoint_get","id":3}"#).expect("valid"),
            InspectionQuery::CheckpointGet {
                id: RequestId::new(3)
            }
        );
    }

    #[tokio::test]
    async fn records_are_written_with_exactly_one_newline() {
        let mut sink = Vec::new();
        let mut writer = RecordWriter::new(&mut sink, 1024);
        for id in 1..=3_u64 {
            assert_eq!(
                writer
                    .write_record(&serde_json::json!({ "id": id }))
                    .await
                    .expect("write"),
                None
            );
        }
        assert_eq!(
            sink,
            br#"{"id":1}
{"id":2}
{"id":3}
"#
        );
    }

    #[tokio::test]
    async fn an_oversized_outbound_record_is_refused_whole() {
        let mut sink = Vec::new();
        let mut writer = RecordWriter::new(&mut sink, 32);
        let error = writer
            .write_record(&serde_json::json!({ "text": "y".repeat(64) }))
            .await
            .expect_err("over the limit");
        assert!(matches!(
            error,
            InspectionError::OutboundRecordTooLarge { limit: 32 }
        ));
        assert!(sink.is_empty(), "nothing partial reached the output");
    }

    #[test]
    fn the_serialization_buffer_retention_is_bounded() {
        let mut buffer = Vec::new();
        let mut sink = LimitedBuffer {
            buffer: &mut buffer,
            limit: 100,
            overflowed: false,
        };
        for _ in 0..10 {
            std::io::Write::write_all(&mut sink, &[b'z'; 10]).expect("within the limit");
        }
        assert!(std::io::Write::write_all(&mut sink, b"z").is_err());
        assert!(sink.overflowed);
        assert_eq!(
            buffer.len(),
            100,
            "the refused write left the buffer at exactly one record's bytes"
        );
    }

    #[tokio::test]
    async fn a_broken_pipe_ends_the_session_normally() {
        struct BrokenPipe;

        impl tokio::io::AsyncWrite for BrokenPipe {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "closed",
                )))
            }

            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }

        let mut writer = RecordWriter::new(BrokenPipe, 1024);
        assert_eq!(
            writer
                .write_record(&serde_json::json!({"id": 1}))
                .await
                .expect("a broken pipe is not a transport error"),
            Some(InspectionEnd::OutputBrokenPipe)
        );
    }
}
