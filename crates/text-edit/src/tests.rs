//! Representative regressions of the shared edit kernel — the same
//! cases the Agent's Edit tool and the Execution Client's
//! `PrepareEdit` both exercise through `apply`.

use super::*;
use std::io::Cursor;
use stream::CHUNK;

fn apply(original: &str, edits: &[Replacement]) -> Result<String, EditFailure> {
    let mut output = Cursor::new(Vec::new());
    match super::apply(
        &mut Cursor::new(original.as_bytes()),
        original.len() as u64,
        edits,
        &mut output,
        || Ok(()),
    ) {
        Ok(size) => {
            assert_eq!(size, output.get_ref().len() as u64);
            assert_eq!(output.position(), 0);
            Ok(String::from_utf8(output.into_inner()).unwrap())
        }
        Err(StreamError::Refused(reason)) => Err(reason),
        Err(other) => panic!("unexpected stream failure {other:?}"),
    }
}

fn edit(old_text: &str, new_text: &str) -> Replacement {
    Replacement {
        old_text: old_text.to_owned(),
        new_text: new_text.to_owned(),
    }
}

#[test]
fn fuzz_replay_bom_and_overlapping_anchors() {
    let source = include_str!("../../../fuzz/corpus/text_edits/bom");
    let edits = [edit("λ", "✓"), edit("λ", "x")];
    assert_eq!(apply(source, &edits[..1]).unwrap(), "\u{feff}✓\r\nb\r\n");
    assert_eq!(
        apply(source, &edits),
        Err(EditFailure::Overlap {
            first: 0,
            second: 1
        })
    );
}

proptest::proptest! {
    #![proptest_config(crate::property_runs::Tier::Pure.config())]
    #[test]
    fn disjoint_utf8_edits_are_simultaneous(
        spans in proptest::collection::vec("[a-z0-9λ界✓ ]{0,32}", 3..=3),
        reverse in proptest::bool::ANY,
    ) {
        let source = format!("{}§{}¶{}", spans[0], spans[1], spans[2]);
        let expected = format!("{}¶{}§{}", spans[0], spans[1], spans[2]);
        let mut changes = [edit("§", "¶"), edit("¶", "§")];
        if reverse { changes.reverse(); }
        proptest::prop_assert_eq!(apply(&source, &changes), Ok(expected));
        changes[1] = changes[0].clone();
        proptest::prop_assert_eq!(apply(&source, &changes), Err(EditFailure::Overlap { first: 0, second: 1 }));
    }
}

#[test]
fn disjoint_replacements_apply_against_one_original_snapshot() {
    let updated = apply(
        "alpha\nbeta\ngamma",
        &[edit("alpha", "A"), edit("gamma", "G")],
    )
    .unwrap();
    assert_eq!(updated, "A\nbeta\nG");
}

#[test]
fn bom_and_each_line_ending_style_are_preserved() {
    for (original, expected) in [
        ("\u{FEFF}one\ntwo\n", "\u{FEFF}one\nTWO\n"),
        ("\u{FEFF}one\r\ntwo\r\n", "\u{FEFF}one\r\nTWO\r\n"),
        ("\u{FEFF}one\rtwo\r", "\u{FEFF}one\rTWO\r"),
    ] {
        assert_eq!(apply(original, &[edit("two", "TWO")]).unwrap(), expected);
    }
}

#[test]
fn edits_with_carriage_returns_normalize_to_the_snapshot() {
    // A model-supplied CRLF anchor still matches the LF-normalized
    // snapshot, and its replacement restores the file's style.
    let updated = apply("a\r\nb\r\n", &[edit("a\r\nb", "x\ny")]).unwrap();
    assert_eq!(updated, "x\r\ny\r\n");
}

#[test]
fn fuzzy_matching_normalizes_quotes_dashes_spaces_and_trailing_whitespace() {
    let original = "\u{2018}quote\u{2019} \u{2014} value\u{00A0}  \nnext";
    let updated = apply(original, &[edit("'quote' - value  ", "changed")]).unwrap();
    assert_eq!(
        updated, "changed\u{00A0}  \nnext",
        "fuzzy matching must not normalize source text outside the matched range"
    );
}

#[test]
fn fuzzy_line_trimming_matches_ecmascript_whitespace() {
    assert_eq!(apply("a\u{feff}\nb", &[edit("a\nb", "c")]).unwrap(), "c");
    assert_eq!(
        apply("a\u{85}\nb", &[edit("a\nb", "c")]),
        Err(EditFailure::Missing { index: 0 })
    );
}

#[test]
fn exact_matching_wins_even_when_the_fuzzy_view_would_be_ambiguous() {
    let updated = apply("\u{2018}same\u{2019}\n'same'", &[edit("'same'", "changed")]).unwrap();
    assert_eq!(updated, "\u{2018}same\u{2019}\nchanged");
}

#[test]
fn exact_and_fuzzy_matches_resolve_independently_per_edit() {
    let original = "\u{2018}same\u{2019}\n'same'\n\u{2018}other\u{2019}";
    let updated = apply(original, &[edit("'same'", "one"), edit("'other'", "two")]).unwrap();
    assert_eq!(updated, "\u{2018}same\u{2019}\none\ntwo");
}

#[test]
fn a_missing_anchor_is_missing_not_ambiguous() {
    assert_eq!(
        apply("content", &[edit("absent", "x")]),
        Err(EditFailure::Missing { index: 0 })
    );
}

#[test]
fn an_ambiguous_anchor_reports_the_occurrence_count() {
    assert_eq!(
        apply("dup dup", &[edit("dup", "x")]),
        Err(EditFailure::Ambiguous {
            index: 0,
            occurrences: DecimalU64::new(2)
        })
    );
}

#[test]
fn overlapping_edits_fail_atomically() {
    assert_eq!(
        apply("abcdef", &[edit("abc", "x"), edit("cde", "y")]),
        Err(EditFailure::Overlap {
            first: 0,
            second: 1
        })
    );
}

#[test]
fn a_noop_replacement_is_a_no_change_failure() {
    assert_eq!(
        apply("same", &[edit("same", "same")]),
        Err(EditFailure::NoChange)
    );
}

#[test]
fn an_empty_request_and_empty_anchor_are_typed() {
    assert_eq!(apply("x", &[]), Err(EditFailure::EmptyEdits));
    assert_eq!(
        apply("x", &[edit("", "y")]),
        Err(EditFailure::EmptyAnchor { index: 0 })
    );
}

#[test]
fn an_unsafe_partial_normalization_range_is_refused() {
    // `ﬃ` decomposes to `ffi`: an anchor of just `fi` selects part of
    // the ligature's source span — one outside normalized scalar claims
    // the remaining byte, so the range is unsafe rather than silently
    // widening.
    assert_eq!(
        apply("a\u{FB03}b", &[edit("fi", "x")]),
        Err(EditFailure::UnsafeNormalization { index: 0 })
    );
    assert_eq!(apply("a\u{FB03}b", &[edit("ffi", "x")]).unwrap(), "axb");
}

#[test]
fn fuzzy_anchors_still_apply_to_original_bytes() {
    let original = "caf\u{0065}\u{0301} done";
    let updated = apply(original, &[edit("cafe\u{0301}", "cafe")]).unwrap();
    assert_eq!(updated, "cafe done");
}

#[test]
fn fuzzy_ambiguity_is_reported_with_its_occurrence_count() {
    assert_eq!(
        apply("\u{2018}a\u{2019}\n\u{2019}a\u{2018}", &[edit("'a'", "x")]),
        Err(EditFailure::Ambiguous {
            index: 0,
            occurrences: DecimalU64::new(2)
        })
    );
}

#[test]
fn large_batches_and_large_individual_replacements_are_not_frame_limited() {
    let edits: Vec<_> = (0..257).map(|i| edit(&format!("[{i}]"), "b")).collect();
    let source: String = edits.iter().map(|edit| edit.old_text.as_str()).collect();
    assert_eq!(apply(&source, &edits).unwrap(), "b".repeat(edits.len()));
    let new = "界".repeat(CHUNK * 6);
    assert_eq!(apply("界", &[edit("界", &new)]).unwrap(), new);
}

#[test]
fn mixed_endings_are_local_to_each_edit_and_preserved_between_matches() {
    let source = "\u{feff}a\r\nb\nkeep\rc\r\nd\nlast";
    let edits = [
        edit("last", "last\nline"),
        edit("c\r\n", "C\nnext\n"),
        edit("b", "B\r\nmore"),
    ];
    assert_eq!(
        apply(source, &edits).unwrap(),
        "\u{feff}a\r\nB\nmore\nkeep\rC\r\nnext\r\nd\nlast\nline"
    );
    assert_eq!(
        apply(source, &[edit("a\nb\n", "a\nb\n")]),
        Err(EditFailure::NoChange)
    );
    assert_eq!(apply("a\rb\n", &[edit("b", "")]).unwrap(), "a\r\n\n");
    assert_eq!(
        apply("a\rb\n", &[edit("a", "first\nline")]).unwrap(),
        "first\rline\rb\n"
    );
}

#[test]
fn a_later_edit_cannot_match_the_result_of_an_earlier_edit() {
    assert_eq!(
        apply("one", &[edit("one", "two"), edit("two", "three")]),
        Err(EditFailure::Missing { index: 1 })
    );
    assert_eq!(
        apply("‘abc’", &[edit("'abc'", "x"), edit("b", "y")]),
        Err(EditFailure::Overlap {
            first: 0,
            second: 1
        })
    );
}

#[test]
fn exact_miss_and_nfkc_expansion_have_a_separate_capacity_refusal() {
    let mut source = "x".repeat(MAX_FUZZY_PROJECTION_ENTRIES);
    assert_eq!(
        apply(&source, &[edit("absent", "y")]),
        Err(EditFailure::Missing { index: 0 })
    );
    source.push('!');
    assert_eq!(
        apply(&source, &[edit("absent", "y")]),
        Err(EditFailure::FuzzyCapacity)
    );
    assert_eq!(
        apply(&source, &[edit("!", "?")]).unwrap().len(),
        source.len()
    );
    assert_eq!(
        apply(&source, &[edit("x", "?")]),
        Err(EditFailure::Ambiguous {
            index: 0,
            occurrences: DecimalU64::new(MAX_FUZZY_PROJECTION_ENTRIES as u64),
        })
    );
    let expanded = "ﬃ".repeat(MAX_FUZZY_PROJECTION_ENTRIES / 3 + 1);
    assert_eq!(
        apply(&expanded, &[edit("fi", "x")]),
        Err(EditFailure::FuzzyCapacity)
    );
}

#[test]
fn a_pathological_combining_run_is_bounded_not_unbounded() {
    let mut source = String::from("base ");
    for _ in 0..64 {
        source.push('\u{0301}');
    }
    let updated = apply(&source, &[edit("base", "root")]).unwrap();
    assert!(updated.starts_with("root "));
}

#[test]
fn indices_report_the_failing_replacement() {
    assert_eq!(
        apply("abc", &[edit("abc", "ABC"), edit("zzz", "q")]),
        Err(EditFailure::Missing { index: 1 })
    );
}

#[test]
fn crlf_expansion_crosses_the_old_file_boundary() {
    let boundary = 2 * 1024 * 1024;
    for length in [boundary - 1, boundary, boundary + 1] {
        let source = "a\r\n".repeat((length - 1) / 3) + &"x".repeat((length - 1) % 3) + "b";
        assert_eq!(source.len(), length);
        let updated = apply(&source, &[edit("b", "c\nd")]).unwrap();
        assert_eq!(updated.len(), length + 3);
        assert!(updated.ends_with("c\r\nd"));
        assert_eq!(apply(&updated, &[edit("c\nd", "b")]).unwrap(), source);
        let same_size = apply(&source, &[edit("b", "!")]).unwrap();
        assert_eq!(same_size.len(), length);
        assert!(same_size.ends_with('!'));
    }
}

#[test]
fn chunk_edges_preserve_bom_first_ending_and_split_utf8() {
    for split in 1.."A\r\n🦀B".len() {
        let prefix = "\u{feff}".to_owned() + &"x".repeat(CHUNK - 3 - split);
        let source = format!("{prefix}A\r\n🦀B\nlast\r");
        assert_eq!(
            apply(&source, &[edit("A\n🦀B", "C\rD")]).unwrap(),
            format!("{prefix}C\r\nD\nlast\r")
        );
    }
    // A held CR followed by an incomplete UTF-8 scalar needs four carry bytes.
    let prefix = "z".repeat(CHUNK - 4);
    let source = format!("{prefix}\r🦀end");
    assert_eq!(
        apply(&source, &[edit("\n🦀", "\nnext")]).unwrap(),
        format!("{prefix}\rnextend")
    );
}

#[test]
fn rolling_windows_count_each_non_overlapping_hit_once() {
    let prefix = "z".repeat(CHUNK - 3);
    let original = format!("{prefix}aaaaaa{}end", "x".repeat(CHUNK));
    assert_eq!(
        apply(&original, &[edit("aa", "b"), edit("end", "tail")]),
        Err(EditFailure::Ambiguous {
            index: 0,
            occurrences: DecimalU64::new(3)
        })
    );
    let prefix = "z".repeat(CHUNK - 2);
    let original = format!("{prefix}abcde");
    assert_eq!(
        apply(&original, &[edit("abc", "x"), edit("cde", "y")]),
        Err(EditFailure::Overlap {
            first: 0,
            second: 1
        })
    );
    assert_eq!(
        apply(&original, &[edit("abc", "ab"), edit("de", "cde")]),
        Err(EditFailure::NoChange)
    );
}

#[test]
fn request_sized_anchor_can_span_multiple_normalized_windows() {
    let anchor = "a\n".repeat(CHUNK * 2) + "!";
    let original = "z".repeat(CHUNK - 1) + &anchor.replace('\n', "\r\n") + "tail";
    assert_eq!(
        apply(&original, &[edit(&anchor, "y")]).unwrap(),
        "z".repeat(CHUNK - 1) + "ytail"
    );
}

#[test]
fn failed_replay_leaves_only_a_partial_private_result() {
    use std::cell::Cell;
    use std::io::{self, Read, Seek, SeekFrom, Write};

    #[derive(Default)]
    struct FullAfterChunk(Cursor<Vec<u8>>);
    impl Read for FullAfterChunk {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }
    impl Seek for FullAfterChunk {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.0.seek(from)
        }
    }
    impl Write for FullAfterChunk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.position() >= CHUNK as u64 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.0.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let input = "x".repeat(CHUNK) + "a";
    for cancel in [false, true] {
        let mut stage = FullAfterChunk::default();
        let checks = Cell::new(0);
        let result = super::apply(
            &mut Cursor::new(input.as_bytes()),
            input.len() as u64,
            &[edit("a", "b")],
            &mut stage,
            || {
                checks.set(checks.get() + 1);
                if cancel && checks.get() == 4 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
        );
        let expected = if cancel {
            io::ErrorKind::Interrupted
        } else {
            io::ErrorKind::StorageFull
        };
        assert!(matches!(result, Err(StreamError::Io(error)) if error.kind() == expected));
        assert_eq!(stage.0.get_ref().len(), CHUNK);
    }
}

#[test]
fn invalid_tail_and_failed_private_writes_cannot_produce_success() {
    let mut source = vec![b'x'; CHUNK];
    source[0] = b'a';
    source.push(0xf0);
    let mut output = Cursor::new(Vec::new());
    assert!(matches!(
        super::apply(
            &mut Cursor::new(&source),
            source.len() as u64,
            &[edit("a", "b")],
            &mut output,
            || Ok(())
        ),
        Err(StreamError::InvalidUtf8)
    ));
    assert_eq!(output.into_inner().len(), 0);
    let mut empty = [];
    let mut full = Cursor::new(&mut empty[..]);
    assert!(
        matches!(super::apply(&mut Cursor::new(b"a"), 1, &[edit("a", "b")], &mut full, || Ok(())),
        Err(StreamError::Io(error)) if error.kind() == std::io::ErrorKind::WriteZero)
    );
}
