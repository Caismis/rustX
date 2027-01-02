use super::*;
use rustx_session::observation::RequestFieldSource;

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
    for target in [9, 10] {
        let store = fragment_fixture();
        for index in 0..3 {
            let attempt = response_start(&store, &format!("prior-{index}"));
            if target == 10 && index == 0 {
                store
                    .advance_turn(&attempt, 1, rustx_session::TurnStep::Start)
                    .unwrap();
            }
            response_complete(&store, &attempt);
        }
        let snapshot = shape_snapshot(&store, 1);
        store.open_request_turn(&snapshot).unwrap();
        let started = store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap()
            .started;
        assert_eq!(started.sequence, target);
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
