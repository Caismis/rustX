#![no_main]

use libfuzzer_sys::fuzz_target;
use rustx_code_mode_protocol::{
    HostMessage, MAX_RAW_CHUNK_BYTES, Output, WorkerMessage, encode_worker, read_host, read_worker,
};
use rustx_execution_protocol::transport::write_record;
use serde_json::json;
use std::io::ErrorKind;

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let mut line = String::from_utf8_lossy(data).into_owned();
    if data.first() == Some(&b'+') {
        line.insert_str(0, &"x".repeat(MAX_RAW_CHUNK_BYTES - 64));
    }
    let msg = WorkerMessage::Output {
        id: data.len() as u32,
        output: Output::Console { line },
    };
    let mut bytes = Vec::new();
    encode_worker(&msg).unwrap().write_to(&mut bytes).unwrap();
    let mut reader = bytes.as_slice();
    assert_eq!(read_worker(&mut reader).unwrap(), Some(msg));
    assert!(reader.is_empty());
    assert_eq!(
        read_worker(&mut &bytes[..bytes.len() - 1])
            .unwrap_err()
            .kind(),
        ErrorKind::UnexpectedEof
    );

    let body = String::from_utf8_lossy(data);
    let mut frame = Vec::new();
    write_record(&mut frame, &json!({"offset":0,"data":body,"last":true})).unwrap();
    assert_eq!(
        read_worker(&mut frame.as_slice()).map_err(|e| e.kind()),
        serde_json::from_str(&body)
            .map(Some)
            .map_err(|_| ErrorKind::InvalidData)
    );
    if data.first() == Some(&b'+') {
        let mut padded = r#"{"type":"cancel"}"#.to_owned();
        padded.push_str(&" ".repeat(MAX_RAW_CHUNK_BYTES - padded.len()));
        for expected in [
            Ok(Some(HostMessage::Cancel {})),
            Err(ErrorKind::InvalidData),
        ] {
            frame.clear();
            write_record(
                &mut frame,
                &json!({"offset": 0, "data": padded, "last": true}),
            )
            .unwrap();
            assert_eq!(
                read_host(&mut frame.as_slice()).map_err(|e| e.kind()),
                expected
            );
            padded.push(' ');
        }
    }
});
