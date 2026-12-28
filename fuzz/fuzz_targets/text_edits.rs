#![no_main]

use libfuzzer_sys::fuzz_target;
use rustx_confined_fs::{PageEnd, PageLimits};
use rustx_text_edit::{EditFailure, Replacement, StreamError, apply};
use std::io::{Cursor, ErrorKind};

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let bounds = PageLimits {
        max_bytes: 4096,
        max_lines: 4097,
    };
    let offset = usize::from(data.first().copied().unwrap_or(0)) % 8 + 1;
    let limit = usize::from(data.last().copied().unwrap_or(0)) % 8 + 1;
    let page = bounds.scan_text(data, offset as u64, Some(limit as u64));
    assert_eq!(
        bounds.scan_text(data, 0, None).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        bounds.scan_text(data, 1, Some(0)).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    let edit = Replacement {
        old_text: "\0".into(),
        new_text: "✓".into(),
    };
    let mut output = Cursor::new(Vec::new());
    let Ok(text) = std::str::from_utf8(data) else {
        assert_eq!(page.unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(matches!(
            apply(
                &mut Cursor::new(data),
                data.len() as u64,
                &[edit],
                &mut output,
                || Ok(())
            ),
            Err(StreamError::InvalidUtf8)
        ));
        return;
    };
    let lines: Vec<_> = text.split('\n').collect();
    let page = page.unwrap();
    assert_eq!(page.original_bytes, data.len() as u64);
    assert_eq!(page.total_lines, lines.len() as u64);
    let start = (offset - 1).min(lines.len());
    let end = (start + limit).min(lines.len());
    assert_eq!(page.text, lines[start..end].join("\n"));
    assert_eq!(
        page.end,
        if offset > lines.len() {
            PageEnd::OffsetPastEnd
        } else if end < lines.len() {
            PageEnd::RequestedLimit
        } else {
            PageEnd::Complete
        }
    );

    // Insert one unique anchor at a scalar boundary, preserving the BOM.
    let mut source = text.replace('\0', "_");
    let pos = source.ceil_char_boundary(source.len() / 2);
    source.insert(pos, '\0');
    let size = source.len() as u64;
    let mut reader = Cursor::new(source.as_bytes());
    let pair = [edit.clone(), edit];
    assert!(matches!(
        apply(&mut reader, size, &pair, &mut output, || Ok(())),
        Err(StreamError::Refused(EditFailure::Overlap {
            first: 0,
            second: 1
        }))
    ));
    let written = apply(&mut reader, size, &pair[..1], &mut output, || Ok(())).unwrap();
    assert_eq!(written, size + 2);
    assert_eq!(output.into_inner(), source.replace('\0', "✓").as_bytes());
});
