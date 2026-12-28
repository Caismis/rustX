use std::io::{self, Cursor};

use rustx_code_mode_protocol::{
    Decoder, HostMessage, MAX_FRAME_BYTES, MAX_RAW_CHUNK_BYTES, MAX_RECORD_BYTES, Output, Reply,
    ScriptOptions, WorkerMessage, encode_host, encode_worker, parse_options, read_host,
    read_worker,
};
use serde_json::json;

#[test]
fn fuzz_replay_console_record() {
    let data = include_str!("../../../fuzz/corpus/code_mode_wire/console");
    let chunk = json!({"offset": 0, "data": data, "last": true});
    let mut frame = Vec::new();
    rustx_execution_protocol::transport::write_record(&mut frame, &chunk).unwrap();
    assert_eq!(
        read_worker(&mut frame.as_slice()).unwrap(),
        Some(WorkerMessage::Output {
            id: 7,
            output: Output::Console { line: "λ".into() },
        })
    );
    frame.pop();
    assert_eq!(
        read_worker(&mut frame.as_slice()).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn console_continuations_require_the_exact_utf8_byte_offset() {
    let data = include_str!("../../../fuzz/corpus/code_mode_wire/console");
    for (cut, _) in data.char_indices().skip(1) {
        let first = json!({"offset": 0, "data": &data[..cut], "last": false});
        for offset in [cut - 1, cut, cut + 1] {
            let last = json!({"offset": offset, "data": &data[cut..], "last": true});
            let mut stream = Vec::new();
            for chunk in [&first, &last] {
                rustx_execution_protocol::transport::write_record(&mut stream, chunk).unwrap();
            }
            let result = read_worker(&mut stream.as_slice());
            if offset == cut {
                assert_eq!(
                    result.unwrap(),
                    Some(WorkerMessage::Output {
                        id: 7,
                        output: Output::Console { line: "λ".into() },
                    })
                );
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
    }
}

#[test]
fn complete_replies_span_records_without_rounding_or_splitting_scalars() {
    let reply = HostMessage::Reply(rustx_code_mode_protocol::Delivery {
        sequence: 1,
        time_ms: 2,
        id: 5,
        reply: Reply::Fulfilled {
            value: json!({"signed": i64::MIN, "unsigned": u64::MAX, "null": null,
                "body": "🦀\n\"".repeat(MAX_FRAME_BYTES / 4)}),
        },
    });
    let mut wire = Vec::new();
    let mut frames = 0;
    for frame in encode_host(&reply).unwrap() {
        let frame = frame.unwrap();
        assert!(frame.as_bytes().len() <= MAX_RECORD_BYTES);
        let chunk: serde_json::Value = serde_json::from_slice(frame.as_bytes()).unwrap();
        assert!(chunk["data"].as_str().unwrap().len() <= MAX_RAW_CHUNK_BYTES);
        frame.write_to(&mut wire).unwrap();
        frames += 1;
    }
    assert!(frames > 1);
    let next = HostMessage::Cancel {};
    encode_host(&next).unwrap().write_to(&mut wire).unwrap();
    let mut stream = Cursor::new(wire);
    assert_eq!(read_host(&mut stream).unwrap(), Some(reply));
    assert_eq!(read_host(&mut stream).unwrap(), Some(next));
    assert_eq!(read_host(&mut stream).unwrap(), None);
}

#[test]
fn output_reassembly_requires_a_complete_contiguous_message() {
    let message = WorkerMessage::Output {
        id: 7,
        output: Output::Text {
            value: json!("x".repeat(MAX_FRAME_BYTES + 1)),
        },
    };
    let mut frames = encode_worker(&message).unwrap();
    let first = frames.next().unwrap().unwrap();
    let mut decoder = Decoder::default();
    assert!(
        decoder
            .push::<WorkerMessage>(first.as_bytes())
            .unwrap()
            .is_none()
    );
    assert!(decoder.push::<WorkerMessage>(first.as_bytes()).is_err());
    let mut wire = Vec::new();
    first.write_to(&mut wire).unwrap();
    assert_eq!(
        read_worker(&mut &wire[..]).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    for frame in frames {
        frame.unwrap().write_to(&mut wire).unwrap();
    }
    assert_eq!(read_worker(&mut &wire[..]).unwrap(), Some(message));
    assert!(read_host(&mut &wire[..]).is_err());
}

#[test]
fn malformed_prefix_chunk_and_payload_are_rejected() {
    for length in [0, u32::try_from(MAX_RECORD_BYTES + 1).unwrap()] {
        assert_eq!(
            read_host(&mut &length.to_be_bytes()[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    for bytes in [&[0, 0][..], &[0, 0, 0, 2, b'{'][..]] {
        assert_eq!(
            read_worker(&mut &bytes[..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
    for chunk in [
        json!({"offset": 1, "data":"x", "last":true}),
        json!({"offset": 0, "data":"", "last":false}),
        json!({"offset": 0, "data":"x".repeat(MAX_RAW_CHUNK_BYTES + 1), "last":false}),
        json!({"offset": 0, "data":r#"{"type":"cancel","extra":true}"#, "last":true}),
        json!({"offset": 0, "data":r#"{"type":"reply","id":1,"reply":{"type":"fulfilled"}}"#, "last":true}),
    ] {
        assert!(
            Decoder::default()
                .push::<HostMessage>(&serde_json::to_vec(&chunk).unwrap())
                .is_err()
        );
    }
}

#[test]
fn first_line_options_are_validated_before_admission() {
    assert_eq!(
        parse_options("return 1").unwrap(),
        ScriptOptions {
            max_output_tokens: 10_000,
            timeout: None
        }
    );
    assert_eq!(
        parse_options(
            "\t// @options: {\"timeout_seconds\":2147483.647,\"max_output_tokens\":0}\r\nreturn 1"
        )
        .unwrap(),
        ScriptOptions {
            max_output_tokens: 0,
            timeout: Some(std::time::Duration::from_millis(2_147_483_647))
        }
    );
    for invalid in [
        "",
        " ",
        "// @options: {}",
        "// @options: []\nreturn 1",
        "// @options: {oops}\nreturn 1",
        "// @options: {\"timeout_seconds\":0}\nreturn 1",
        "// @options: {\"timeout_seconds\":null}\nreturn 1",
        "// @options: {\"timeout_seconds\":1.00000000000000001}\nreturn 1",
        "// @options: {\"timeout_seconds\":2147483.648}\nreturn 1",
        "// @options: {\"max_output_tokens\":-1}\nreturn 1",
        "// @options: {\"max_output_tokens\":9007199254740992}\nreturn 1",
        "// @options: {\"other\":42}\nreturn 1",
    ] {
        assert!(parse_options(invalid).is_err(), "{invalid}");
    }
}
