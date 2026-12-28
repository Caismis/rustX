#![no_main]

use libfuzzer_sys::fuzz_target;
use rustx_process_supervisor::output_text::IncrementalUtf8Decoder;

fuzz_target!(|data: &[u8]| {
    if data.len() > 256 {
        return;
    }
    let width = 1 + usize::from(data.first().copied().unwrap_or(0)) % 4;
    for end in 0..=data.len() {
        let mut decoder = IncrementalUtf8Decoder::default();
        let mut text = String::new();
        for chunk in data[..end].chunks(width) {
            text.push_str(&decoder.push(chunk));
        }
        // Only a proper prefix of a scalar can remain pending at EOF.
        let incomplete = (end.saturating_sub(3)..end).any(|start| {
            std::str::from_utf8(&data[start..end])
                .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
        });
        let eof = decoder.finish();
        assert_eq!(eof, if incomplete { "�" } else { "" });
        text.push_str(&eof);
        assert_eq!(text, String::from_utf8_lossy(&data[..end]));
        assert!(decoder.finish().is_empty());
    }
});
