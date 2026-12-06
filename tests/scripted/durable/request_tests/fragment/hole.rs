use super::*;

use crate::scripted_suites::durable::request_tests::fragment::shape::assert_shape_oracle;
use crate::scripted_suites::durable::request_tests::fragment::shape::shape_oracle;
use crate::scripted_suites::durable::request_tests::fragment::shape::shape_snapshot;

// Occurrence coordinates are generated only from the original RequestStart and
// the native selected rank. There is no per-R hole table or copied binding list.
pub fn hole_path(item: u64) -> Vec<String> {
    vec![
        "messages".into(),
        item.to_string(),
        "provenance_source".into(),
    ]
}

#[test]
fn t08_t12_t19_decimal_request_and_rank_widths_match_the_original_full_producer() {
    let store = fragment_fixture();
    for turn in 1..=10 {
        let snapshot = shape_snapshot(&store, turn);
        let started = store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap()
            .started;
        if started.sequence == 9 || started.sequence == 10 {
            let oracle = shape_oracle(&store, &snapshot, started.sequence);
            assert_shape_oracle(&store, &snapshot, started.sequence, &oracle);
            for rank in [0, 9, 10, 12] {
                let field = store
                    .request_field_header_at(started.sequence, started.sequence, &hole_path(rank))
                    .unwrap();
                assert_eq!(
                    field.value["domain"],
                    format!("trace.records.{}.detail.request.messages", started.sequence)
                );
                assert_eq!(field.value["item_offset"], serde_json::json!(rank));
            }
        }
    }
}

pub fn width_boundary_store(length: usize) -> SqliteConversationStore {
    use crate::durable::sqlite::test_support::{checkpoint_commit_fixture, checkpoint_fixture};
    let store = store();
    store
        .initialize(&[user_message("width-owned-message", "original native input")])
        .unwrap();
    let checkpoint = checkpoint_fixture(&store, "width-checkpoint", 1, &"x".repeat(length));
    store
        .commit_projection(checkpoint_commit_fixture(&store, checkpoint, None))
        .unwrap();
    store
}
#[test]
fn t08_t19_exact_j_rank_pair_variants_preserve_admission_and_every_original_byte_at_the_16k_boundary()
 {
    let prototype = width_boundary_store(15000);
    let snapshot = shape_snapshot(&prototype, 1);
    let input = snapshot.input.messages();
    assert!(matches!(
        input.get(0),
        Some(rustx_types::model::input::ModelInputMessage::Derived(_))
    ));
    let length = observation_request::composed::boundary_length(
        &prototype.lock().unwrap(),
        prototype.conversation_id(),
        input.get(0).unwrap(),
        &snapshot.input[0],
    );
    assert!((14000..=16384).contains(&length));
    let actual = width_boundary_store(length);
    let snapshot = shape_snapshot(&actual, 1);
    let input = snapshot.input.messages();
    let before = actual.presentation_frontier().unwrap();
    observation_request::composed::assert_variants(
        &actual.lock().unwrap(),
        actual.conversation_id(),
        input.get(0).unwrap(),
        &snapshot.input[0],
    );
    assert_eq!(
        actual.presentation_frontier().unwrap(),
        before,
        "private encoder proof publishes no request or fake journal fact"
    );
    assert_eq!(
        actual.load_canonical().unwrap(),
        vec![user_message("width-owned-message", "original native input")]
    );
}

#[test]
fn t19_composed_branch_reuses_its_already_authenticated_native_node() {
    let store = fragment_fixture();
    let snapshot = fragment_snapshot(&store, 1, 0);
    let sequence = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started
        .sequence;
    observation_request::composed::assert_single_native_validation(
        &store.lock().unwrap(),
        sequence,
    );
    assert_fragment_oracle(&store, &snapshot, sequence);
}

#[test]
fn repeated_native_leaves_do_not_recompute_template_metrics() {
    let store = fragment_fixture();
    let first = shape_snapshot(&store, 1);
    observation_request::composed::take_work();
    let started = store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap()
        .started;
    let work = observation_request::composed::take_work();
    assert_eq!(work.new_leaves, first.input.len());
    assert_eq!(work.leaf_width_calls, work.new_leaves);
    assert_eq!(work.width_hole_encodes, 0);
    assert!(work.width_hole_reuses >= work.new_leaves);
    assert_shape_oracle(
        &store,
        &first,
        started.sequence,
        &shape_oracle(&store, &first, started.sequence),
    );
    let repeated = shape_snapshot(&store, 2);
    observation_request::composed::take_work();
    let next = store
        .commit_model_turn_start(&[], &repeated, Utc::now())
        .unwrap()
        .started;
    let work = observation_request::composed::take_work();
    assert_eq!(work.new_leaves, 0);
    assert_eq!(work.leaf_width_calls, 0);
    assert_eq!(work.width_hole_encodes, 0);
    assert_shape_oracle(
        &store,
        &repeated,
        next.sequence,
        &shape_oracle(&store, &repeated, next.sequence),
    );
}
