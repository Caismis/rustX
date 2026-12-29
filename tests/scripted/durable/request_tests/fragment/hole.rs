use super::*;
use rustx_durable::store::observation::RequestFieldSource;

use crate::scripted_suites::durable::request_tests::fragment::shape::assert_shape_oracle;
use crate::scripted_suites::durable::request_tests::fragment::shape::shape_oracle;
use crate::scripted_suites::durable::request_tests::fragment::shape::shape_snapshot;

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
                    .request_field_header_at(
                        RequestFieldSource::Frozen(started.sequence),
                        started.sequence,
                        &hole_path(rank),
                    )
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
