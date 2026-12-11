use std::io::{self, Cursor};

use rustx_code_mode_protocol::{
    HostMessage, MAX_FRAME_BYTES, MAX_OUTPUT_BYTES, MAX_RECORD_BYTES, Reply, WorkerMessage,
    decode_host, decode_worker, encode_host, read_host, read_worker,
};
use serde_json::json;

#[test]
fn encoded_reply_is_framed_json_with_exact_integers() {
    let reply = HostMessage::Reply {
        id: 5,
        reply: Reply::Fulfilled {
            value: json!({"signed": i64::MIN, "unsigned": u64::MAX, "empty": null}),
        },
    };
    let encoded = encode_host(&reply).unwrap();
    let mut wire = Vec::new();
    encoded.write_to(&mut wire).unwrap();
    let (prefix, body) = wire.split_at(4);
    assert_eq!(
        u32::from_be_bytes(prefix.try_into().unwrap()) as usize,
        body.len()
    );
    assert_eq!(encoded.as_bytes(), body);
    assert!(
        std::str::from_utf8(body)
            .unwrap()
            .contains("18446744073709551615")
    );
    assert_eq!(decode_host(body).unwrap(), reply);
    let mut stream = Cursor::new(wire);
    assert_eq!(read_host(&mut stream).unwrap(), Some(reply));
    assert_eq!(read_host(&mut stream).unwrap(), None);
}

#[test]
fn entire_frame_has_an_exact_limit() {
    let start = |code| HostMessage::Start {
        code,
        timeout_ms: 1000,
        output_limit: MAX_OUTPUT_BYTES,
    };
    let overhead = encode_host(&start(String::new())).unwrap().as_bytes().len();
    let message = start(" ".repeat(MAX_RECORD_BYTES - overhead));
    let frame = encode_host(&message).unwrap();
    let mut wire = Vec::new();
    frame.write_to(&mut wire).unwrap();
    assert_eq!(wire.len(), MAX_FRAME_BYTES);
    assert_eq!(read_host(&mut &wire[..]).unwrap(), Some(message));
    assert_eq!(
        encode_host(&start(" ".repeat(MAX_RECORD_BYTES - overhead + 1)))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn malformed_prefix_body_and_direction_are_rejected() {
    for length in [0, u32::try_from(MAX_RECORD_BYTES + 1).unwrap()] {
        assert_eq!(
            read_host(&mut &length.to_be_bytes()[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    assert_eq!(
        read_host(&mut &[0, 0][..]).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        read_worker(&mut &[0, 0, 0, 2, b'{'][..])
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert!(decode_host(br#"{"type":"cancel","extra":true}"#).is_err());
    assert!(decode_host(br#"{"type":"reply","id":1,"reply":{"type":"fulfilled"}}"#).is_err());
    assert!(decode_worker(br#"{"type":"cancel"}"#).is_err());
    assert!(matches!(
        decode_worker(br#"{"type":"finished","id":1,"result":{"type":"succeeded"}}"#).unwrap(),
        WorkerMessage::Finished { id: 1, .. }
    ));
}
