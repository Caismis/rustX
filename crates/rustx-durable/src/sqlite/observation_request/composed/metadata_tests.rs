use super::*;
use crate::read_layout::{READ_WORK, take_field_preview_work};

#[derive(serde::Serialize, schemars::JsonSchema)]
struct RawFixture<'a> {
    messages: Vec<u8>,
    revision: u64,
    #[schemars(with = "serde_json::Value")]
    raw: &'a serde_json::value::RawValue,
    tail: &'a str,
}
fn source(raw: &str, tail: &str) -> SeekableObservationSource {
    let raw = serde_json::value::RawValue::from_string(raw.into()).unwrap();
    SeekableObservationSource::new(&RawFixture {
        messages: vec![],
        revision: u64::MAX,
        raw: &raw,
        tail,
    })
    .unwrap()
}
fn connection() -> Connection {
    let connection = Connection::open_in_memory().unwrap();
    super::super::create_schema(&connection).unwrap();
    super::super::install_workspace(&connection).unwrap();
    connection
}
fn entries(connection: &Connection, root: &index::Reference) -> Vec<(String, Vec<u8>)> {
    let page = index::inspect_page(
        &index::load_blob(
            connection,
            index::BlobRef {
                id: root.id,
                hash: root.hash,
            },
        )
        .unwrap(),
    );
    if let Some(values) = page.get("entries").and_then(serde_json::Value::as_array) {
        return values
            .iter()
            .map(|entry| {
                (
                    entry[0].as_str().unwrap().to_owned(),
                    serde_json::from_value(entry[1].clone()).unwrap(),
                )
            })
            .collect();
    }
    page["children"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|child| entries(connection, &serde_json::from_value(child.clone()).unwrap()))
        .collect()
}
fn fragment_evidence(connection: &Connection, fragment: &Fragment) -> String {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(
        &mut hash,
        &(
            fragment.length,
            fragment.max_path,
            fragment.max_key_path,
            &fragment.bytes,
        ),
    )
    .unwrap();
    for (key, record) in entries(connection, &fragment.fields) {
        serde_json::to_writer(&mut hash, &(&key, record)).unwrap();
        if let Some(encoded) = key.strip_prefix('F') {
            let path: Vec<String> = serde_json::from_str(encoded).unwrap();
            let field = super::super::read::fragment_field(connection, fragment, &path).unwrap();
            serde_json::to_writer(&mut hash, &field).unwrap();
        }
    }
    hash.finalize().to_hex().to_string()
}
#[test]
fn geometry_capture_preserves_eager_headers_and_raw_chunks_without_preview_mirrors() {
    let fixtures = [
        r#"{"z":1.00,"a":-0.0,"escape":"\u6c34","u":18446744073709551615,"@0":{"$key":true}}"#.to_owned(),
        serde_json::json!({"dense":(0..70).collect::<Vec<_>>(), "long":"水".repeat(6000), "key".repeat(100): [true,false,null]}).to_string(),
    ];
    let full = [
        (
            "8f8db90b572ecf5d495a232dacb702146611a8b39bce279729b627431d8f8269",
            1166,
            383,
            2,
            306,
        ),
        (
            "db6587abad289dba353d9a35ed9cc66a832bf97ecfbe1a91a898e66ec64b8903",
            27486,
            3096,
            8,
            18864,
        ),
    ];
    let prefix = (
        "04f159355d913795e508d2b41403e002470651df5366120fe3162b0848a657ab",
        281,
        86,
        3,
        79,
    );
    let suffix = (
        "66e0e2ebe74ecaaef7758f1b94cd09faf36dba6baaec9a3cf35a01df5da4dbfb",
        135,
        31,
        2,
        25,
    );
    for (raw, full) in fixtures.into_iter().zip(full) {
        let source = source(&raw, "suffix");
        let reader = source.byte_reader().unwrap();
        let original = source.read(&[], 0, 65536).unwrap().bytes;
        let total = original.len() as u64;
        let (start, end, _) = geometry(&source, &["raw".into()]).unwrap();
        for ((start, end), (digest, page_limit, record_limit, reads, byte_limit)) in
            [(0, total), (0, start), (end, total)]
                .into_iter()
                .zip([full, prefix, suffix])
        {
            let connection = connection();
            READ_WORK.with(|work| work.set((0, 0)));
            take_field_preview_work();
            let fragment = persist_part(&connection, &source, &reader, start, end).unwrap();
            assert_eq!(take_field_preview_work().0, 0);
            let work = READ_WORK.with(std::cell::Cell::get);
            assert!(work.0 <= reads && work.1 <= byte_limit, "{work:?}");
            let stored: usize = connection
                .query_row(
                    "SELECT sum(length(bytes)) FROM request_source_pages",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(stored < page_limit);
            assert!(
                entries(&connection, &fragment.fields)
                    .iter()
                    .map(|(_, value)| value.len())
                    .sum::<usize>()
                    < record_limit
            );
            assert_eq!(fragment_evidence(&connection, &fragment), digest);
            assert_eq!(
                bytes(&connection, &fragment, 0, fragment.length).unwrap(),
                original[usize::try_from(start).unwrap()..usize::try_from(end).unwrap()]
            );
            if start == 0 && end == total && raw.starts_with(r#"{"z""#) {
                let (start, end, _, header, _) = super::super::read::fragment_field(
                    &connection,
                    &fragment,
                    &["raw".into(), "escape".into()],
                )
                .unwrap();
                assert_eq!(header, "\"水\"".as_bytes());
                assert_eq!(
                    bytes(&connection, &fragment, start, end).unwrap(),
                    br#""\u6c34""#
                );
            }
        }
    }
}
#[test]
fn metadata_capture_preserves_duplicate_and_numeric_error_rejection() {
    let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
    for raw in [r#"{"duplicate":1,"duplicate":2}"#, "[1e400]", &deep] {
        let source = source(raw, "suffix");
        let reader = source.byte_reader().unwrap();
        let total = source.read(&[], 0, 1).unwrap().readable_end;
        assert!(persist_part(&connection(), &source, &reader, 0, total).is_err());
    }
}
#[test]
fn range_filter_skips_preview_work_but_keeps_selected_facts() {
    let source = source(
        &serde_json::json!((0..70).collect::<Vec<_>>()).to_string(),
        "suffix",
    );
    let reader = source.byte_reader().unwrap();
    let (_, end, _) = geometry(&source, &["raw".into()]).unwrap();
    let total = source.read(&[], 0, 1).unwrap().readable_end;
    take_field_preview_work();
    persist_part(&connection(), &source, &reader, end, total).unwrap();
    assert_eq!(take_field_preview_work(), (0, 75));
}

fn capture_evidence(source: &SeekableObservationSource) -> Result<String, ConversationStoreError> {
    let connection = connection();
    let reader = source.byte_reader().unwrap();
    let total = source.read(&[], 0, 1).unwrap().readable_end;
    let fragment = persist_part(&connection, source, &reader, 0, total)?;
    Ok(fragment_evidence(&connection, &fragment))
}

fn assert_validation_spans(source: &SeekableObservationSource, paths: &[&[&str]]) {
    let total = source.read(&[], 0, 1).unwrap().readable_end;
    let expected_bytes = paths
        .iter()
        .map(|path| {
            let path = path
                .iter()
                .map(|part| (*part).to_owned())
                .collect::<Vec<_>>();
            let (start, end, _) = geometry(source, &path).unwrap();
            usize::try_from(end - start).unwrap()
        })
        .sum::<usize>();
    READ_WORK.with(|work| work.set((0, 0)));
    let connection = connection();
    let mut spool = FactSpool::new(&connection);
    capture_facts(
        &mut spool,
        source,
        &source.byte_reader().unwrap(),
        0,
        total,
        |_| Ok(()),
    )
    .unwrap();
    let actual = READ_WORK.with(|work| work.replace((0, 0)));
    assert_eq!(
        actual,
        (paths.len(), expected_bytes),
        "only maximal covered bounded subtrees need byte validation; no previews"
    );
}
fn dense_subtree() -> serde_json::Value {
    serde_json::json!({"branch":{"rows":(0..70).map(|n| {
        serde_json::json!({"n":n,"@0":{"$key":true},"escaped":"水🙂\"\\\n"})
    }).collect::<Vec<_>>()}})
}
#[test]
fn nested_bounded_subtrees_reuse_validation_without_changing_fragments() {
    let dense = dense_subtree();
    let small = source(&dense.to_string(), "suffix");
    assert!(small.read(&[], 0, 1).unwrap().readable_end < 16_384);
    assert_eq!(
        capture_evidence(&small).unwrap(),
        "0b6e9c453cb9abbc05a3b89c72206bd9c32141222e3a511e6779095c4b1e4554"
    );
    assert_validation_spans(&small, &[&[]]);

    let mixed = source(
        &serde_json::json!({"left":dense,"padding":"x".repeat(17_000),"right":dense}).to_string(),
        "suffix",
    );
    assert!(mixed.read(&[], 0, 1).unwrap().readable_end > 16_384);
    assert_eq!(
        capture_evidence(&mixed).unwrap(),
        "96209e56f1c33e0201bff10e90f27593b3a8d15d5e35876457daf54ccfd19546"
    );
    assert_validation_spans(
        &mixed,
        &[
            &["messages"],
            &["revision"],
            &["raw", "left"],
            &["raw", "right"],
            &["tail"],
        ],
    );

    // Reserved keys receive distinct ordinal aliases. Count the original
    // entries even though serde Value previews normalize equal object keys.
    let aliases = format!(
        "{{{}}}",
        (0..40)
            .map(|n| format!("\"@0\":{n}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let aliases = source(&aliases, "suffix");
    assert_eq!(
        capture_evidence(&aliases).unwrap(),
        "d1b3a1a00f076d332c8347e491ce98e2e19da28636216d9802d786389a562806"
    );
    assert_validation_spans(&aliases, &[&[]]);
}
#[test]
fn bounded_validation_still_rejects_hidden_errors_and_uncovered_siblings() {
    let dense = dense_subtree().to_string();
    let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
    for invalid in [r#"{"duplicate":1,"duplicate":2}"#, "[1e400]", &deep] {
        let small = source(
            &format!("{{\"first\":{dense},\"late\":{invalid}}}"),
            "suffix",
        );
        assert!(small.read(&[], 0, 1).unwrap().readable_end < 16_384);
        assert!(matches!(
            capture_evidence(&small),
            Err(ConversationStoreError::Storage(_))
        ));
        let mixed = source(
            &format!(
                "{{\"left\":{dense},\"padding\":\"{}\",\"right\":{invalid}}}",
                "x".repeat(17_000)
            ),
            "suffix",
        );
        assert!(matches!(
            capture_evidence(&mixed),
            Err(ConversationStoreError::Storage(_))
        ));
    }
}
#[test]
fn bounded_validation_preserves_byte_node_and_serde_depth_boundaries() {
    let dense = dense_subtree().to_string();
    let base = source(&dense, "").read(&[], 0, 1).unwrap().readable_end;
    for (length, digest) in [16_383, 16_384, 16_385].into_iter().zip([
        "b7bff7a5d4feef636dd301761c355f8858f8f9aaadb155e5e2bb1af484e03484",
        "b44149cf6d940be6ad6a44e5d7f687ff4838a3df2e50378435495baae6aad37b",
        "f50b8379c3d180da95bd336a972d244a0164af8f728617cbbf8bc770ba9fb01f",
    ]) {
        let fixture = source(&dense, &"x".repeat(usize::try_from(length - base).unwrap()));
        assert_eq!(fixture.read(&[], 0, 1).unwrap().readable_end, length);
        assert_eq!(capture_evidence(&fixture).unwrap(), digest);
        if length <= 16_384 {
            assert_validation_spans(&fixture, &[&[]]);
        } else {
            assert_validation_spans(
                &fixture,
                &[&["messages"], &["revision"], &["raw"], &["tail"]],
            );
        }
    }
    for (children, digest) in [30, 31, 32, 33].into_iter().zip([
        "b42c652492467e8caa4ca6f6152ca68db3de1643931048517e964f0b20eef0e5",
        "e254368e268e87a87cc5e253df4d663f8f633d4962967ffd5dc710ff78a833ab",
        "830e805f7a102cf84b94b734f7485838e1e81498c97a51bdc8e40f43f6ba3925",
        "4f7dd0c7ed8bf5bc84e4a33a042436808a9c6c9acdc820d0d3cbca57e225c138",
    ]) {
        let fixture = source(
            &serde_json::json!((0..children).collect::<Vec<_>>()).to_string(),
            "",
        );
        assert_eq!(capture_evidence(&fixture).unwrap(), digest);
    }
    for (depth, expected) in (123..=130).zip([
        Some("9d72add18f8e0614b94b92affec2b28d8057786f2059cb8639e4b5421e7d49db"),
        Some("5c8b2c91bc8f9fc4042e12e30bf112d62576df7555474644e5493a07e7915aba"),
        Some("222bbf0bd99b645073e1d136d0606a5fa7ddc3d0533ed5cf697bf21b6c393071"),
        Some("b31bee3d1a2e02d1511b58ad7d8f6fc87ad54918c0efd72ed1d94d1f8f9cbd60"),
        None,
        None,
        None,
        None,
    ]) {
        let fixture = source(&format!("{}0{}", "[".repeat(depth), "]".repeat(depth)), "");
        let result = capture_evidence(&fixture);
        if let Some(digest) = expected {
            assert_eq!(result.unwrap(), digest);
        } else {
            assert!(matches!(result, Err(ConversationStoreError::Storage(_))));
        }
    }
}
