#![no_main]

use libfuzzer_sys::fuzz_target;
use rustx_execution_protocol::{
    CancelDisposition,
    transport::{MAX_RECORD_BYTES, read_optional_record},
};
use std::io::{self, ErrorKind, Read};

struct Partial<'a> {
    bytes: &'a [u8],
    width: usize,
}
impl Read for Partial<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.width);
        self.bytes.read(&mut buf[..n])
    }
}

fuzz_target!(|body: &[u8]| {
    if body.len() > 4096 {
        return;
    }
    let width = 1 + usize::from(body.first().copied().unwrap_or(0)) % 8;
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(body);
    let read = |bytes: &[u8]| {
        read_optional_record::<CancelDisposition>(&mut Partial { bytes, width })
            .map_err(|e| e.kind())
    };
    assert_eq!(read(&[]), Ok(None));
    let cut = 1 + usize::from(body.last().copied().unwrap_or(0)) % (frame.len() - 1);
    for end in [cut, frame.len() - 1] {
        assert_eq!(read(&frame[..end]), Err(ErrorKind::UnexpectedEof));
    }
    assert_eq!(
        read(&frame),
        serde_json::from_slice(body)
            .map(Some)
            .map_err(|_| ErrorKind::InvalidData)
    );
    for length in [0, MAX_RECORD_BYTES as u32 + 1] {
        assert_eq!(read(&length.to_be_bytes()), Err(ErrorKind::InvalidData));
    }
});
