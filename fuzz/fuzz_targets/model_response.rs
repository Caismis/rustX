#![no_main]

use futures_util::{FutureExt, StreamExt, stream};
use libfuzzer_sys::fuzz_target;
use rustx_types::model::adapter::{
    anthropic::wire::{WireEvent, WireParseError, parse_event},
    response_budget::{ResponseBudgetExceeded, bounded},
};

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let split = data.len() / 2;
    let chunks = [
        data[..split].to_vec(),
        data[split..].to_vec(),
        vec![b'!'],
        vec![b'?'],
    ];
    let body = reqwest::Body::wrap_stream(stream::iter(chunks.map(Ok::<_, std::io::Error>)));
    let response = bounded(http::Response::new(body).into(), data.len());
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    // The in-memory stream is always ready, including after its terminal error.
    loop {
        match stream
            .next()
            .now_or_never()
            .unwrap()
            .expect("missing budget error")
        {
            Ok(chunk) => bytes.extend_from_slice(&chunk),
            Err(error) => {
                assert!(ResponseBudgetExceeded::from_body_error(&error).is_some());
                assert!(stream.next().now_or_never().unwrap().is_none());
                break;
            }
        }
    }
    assert_eq!(bytes, data);
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return;
    };
    for line in text.lines() {
        let event = parse_event(line);
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            assert!(matches!(event, Err(WireParseError::Json(_))));
            continue;
        };
        match value["type"].as_str() {
            Some("message_stop") => {
                assert!(matches!(event, Ok(WireEvent::MessageStop)));
                break;
            }
            Some("ping") => assert!(matches!(event, Ok(WireEvent::Ping))),
            Some("content_block_stop") => match value.get("index") {
                None => assert!(matches!(event, Err(WireParseError::MissingIndex(_)))),
                Some(n) => match n.as_u64().and_then(|v| u32::try_from(v).ok()) {
                    Some(expected) => assert!(
                        matches!(event, Ok(WireEvent::ContentBlockStop { index }) if index == expected)
                    ),
                    None => assert!(matches!(event, Err(WireParseError::InvalidIndex(_)))),
                },
            },
            _ => assert!(!matches!(event, Ok(WireEvent::MessageStop))),
        }
    }
});
