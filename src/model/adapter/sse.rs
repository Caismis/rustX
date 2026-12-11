//! SSE framing shared by the model HTTP adapters. Reconnection fields are
//! ignored because each adapter invocation owns a single HTTP attempt.

use std::pin::Pin;

use bytes::{Buf, Bytes};
use futures_util::{Stream, StreamExt, stream};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SseFrame {
    Comment,
    Event { name: String, data: Option<String> },
}

#[derive(Debug, thiserror::Error)]
pub(super) enum SseError<E> {
    #[error("Transport error: {0}")]
    Transport(E),
    #[error("UTF-8 error: {0}")]
    Utf8(#[from] std::str::Utf8Error),
}

pub(super) type SseStream<E> = Pin<Box<dyn Stream<Item = Result<SseFrame, SseError<E>>> + Send>>;

pub(super) fn decode<E: 'static>(
    body: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
) -> SseStream<E> {
    Box::pin(stream::unfold(
        (Box::pin(body.fuse()), Decoder::default()),
        |(mut body, mut decoder)| async move {
            loop {
                match decoder.next_frame() {
                    Ok(Some(frame)) => return Some((Ok(frame), (body, decoder))),
                    Err(error) => return Some((Err(error.into()), (body, decoder))),
                    Ok(None) => {}
                }
                match body.next().await {
                    Some(Ok(chunk)) => decoder.chunk = chunk,
                    Some(Err(error)) => {
                        return Some((Err(SseError::Transport(error)), (body, decoder)));
                    }
                    None => {
                        // EOF discards an unterminated line, but invalid UTF-8 is still an error.
                        let line = std::mem::take(&mut decoder.line);
                        return std::str::from_utf8(&line)
                            .err()
                            .map(|error| (Err(error.into()), (body, decoder)));
                    }
                }
            }
        },
    ))
}

#[derive(Default)]
struct Decoder {
    chunk: Bytes,
    line: Vec<u8>,
    after_cr: bool,
    has_read_line: bool,
    name: String,
    data: Option<String>,
}

impl Decoder {
    fn next_frame(&mut self) -> Result<Option<SseFrame>, std::str::Utf8Error> {
        while !self.chunk.is_empty() {
            if std::mem::take(&mut self.after_cr) && self.chunk[0] == b'\n' {
                self.chunk.advance(1);
            }
            let end = self
                .chunk
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'));
            let Some(end) = end else {
                self.line
                    .extend_from_slice(&std::mem::take(&mut self.chunk));
                break;
            };
            self.line.extend_from_slice(&self.chunk[..end]);
            self.after_cr = self.chunk[end] == b'\r';
            self.chunk.advance(end + 1);

            let line = std::str::from_utf8(&self.line);
            let frame = line.map(|mut line| {
                if !std::mem::replace(&mut self.has_read_line, true) {
                    line = line.strip_prefix('\u{feff}').unwrap_or(line);
                }
                parse_line(line, &mut self.name, &mut self.data)
            });
            self.line.clear();
            if let Some(frame) = frame? {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }
}

fn parse_line(line: &str, name: &mut String, data: &mut Option<String>) -> Option<SseFrame> {
    if line.is_empty() {
        let name = std::mem::take(name);
        let data = data.take();
        // OpenAI-compatible gateways can send a named keepalive with no data field.
        return (data.is_some() || !name.is_empty()).then_some(SseFrame::Event { name, data });
    }
    if line.starts_with(':') {
        return Some(SseFrame::Comment);
    }
    let (field, value) = line.split_once(':').unwrap_or((line, ""));
    let value = value.strip_prefix(' ').unwrap_or(value);
    match field {
        "event" => {
            name.clear();
            name.push_str(value);
        }
        "data" => {
            if let Some(data) = data {
                data.push('\n');
                data.push_str(value);
            } else {
                *data = Some(value.to_owned());
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::poll;
    use std::task::Poll;

    #[tokio::test]
    async fn comments_require_complete_utf8_lines_across_chunks() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut frames = decode(stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|chunk| (chunk, rx))
        }));
        for chunk in [b"\r\n\n: keep-".as_slice(), b"alive \xc3", b"\xa9"] {
            tx.send(Ok::<_, std::convert::Infallible>(Bytes::from_static(chunk)))
                .unwrap();
            assert_eq!(poll!(frames.next()).map(|_| ()), Poll::Pending);
        }
        tx.send(Ok(Bytes::from_static(b"\r"))).unwrap();
        assert_eq!(frames.next().await.unwrap().unwrap(), SseFrame::Comment);
        tx.send(Ok(Bytes::from_static(b"\n\r\n: incomplete")))
            .unwrap();
        drop(tx);
        assert!(frames.next().await.is_none());
    }

    #[tokio::test]
    async fn comments_do_not_dispatch_or_change_pending_event_data() {
        let mut frames = decode(stream::iter([Ok::<_, std::convert::Infallible>(
            Bytes::from_static(
                b"\xef\xbb\xbfevent: custom\rdata: first\r\n: OPENROUTER PROCESSING\ndata:  second\n\nevent: keepalive\n\n",
            ),
        )]));
        assert_eq!(frames.next().await.unwrap().unwrap(), SseFrame::Comment);
        assert_eq!(
            frames.next().await.unwrap().unwrap(),
            SseFrame::Event {
                name: "custom".into(),
                data: Some("first\n second".into()),
            },
        );
        assert_eq!(
            frames.next().await.unwrap().unwrap(),
            SseFrame::Event {
                name: "keepalive".into(),
                data: None,
            },
        );
        assert!(frames.next().await.is_none());
    }

    #[tokio::test]
    async fn invalid_utf8_in_a_comment_is_distinct_from_transport_failure() {
        let mut frames = decode(stream::iter([
            Ok(Bytes::from_static(b": invalid \xff\n")),
            Err("connection reset"),
        ]));
        assert!(matches!(frames.next().await, Some(Err(SseError::Utf8(_)))));
        assert!(matches!(
            frames.next().await,
            Some(Err(SseError::Transport("connection reset")))
        ));
    }
}
