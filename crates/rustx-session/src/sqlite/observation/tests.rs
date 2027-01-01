//! Bounded observation regressions of the SQLite store.

use crate::observation::EnvelopeNativeObservation;
use crate::sqlite::test_support::*;
use crate::sqlite::*;

use rustx_events::types::RuntimeEvent;
use rustx_identity::{AttemptId, ConversationId, TurnId};

mod event_probe;
pub mod inspection;
#[test]
fn trace_count_is_pinned_by_journal_cut_and_survives_a_rejected_append() {
    let id = ConversationId::new("conv_2be184c1-ab11-725b-82c3-81daea936179");
    let store = Session::in_memory(id.clone()).unwrap();
    store.observe_commits();
    let make = |label: &str| {
        let mut event = envelope(
            &id,
            label,
            Some(AttemptId::new("trace-count")),
            RuntimeEvent::TurnStarted,
        );
        event.turn_id = Some(TurnId::new("1"));
        event
    };
    let first = store.append_fixture_event(make("first")).unwrap();
    assert_eq!(store.observation_trace_total(first.sequence).unwrap(), 1);
    store
        .lock()
        .unwrap()
        .execute_batch(
            "ALTER TABLE entries ADD COLUMN reject_test_event INTEGER CHECK(event_id!='rejected');",
        )
        .unwrap();
    assert!(store.append_fixture_event(make("rejected")).is_err());
    assert_eq!(store.event_high_watermark().unwrap(), first.sequence);
    let second = store.append_fixture_event(make("second")).unwrap();
    assert_eq!(second.sequence, 2);
    assert_eq!(
        second.observation.native_batch().unwrap().trace_total,
        Some(2)
    );
    assert_eq!(store.observation_trace_total(second.sequence).unwrap(), 2);
    assert_eq!(store.observation_trace_total(first.sequence).unwrap(), 1);
}

#[test]
fn t12_t19_native_failure_receipt_and_range_preserve_public_normalization() {
    let id = ConversationId::new("conv_2be184c1-ab11-725b-82c3-81daea936187");
    let store = Session::in_memory(id.clone()).unwrap();
    store.observe_commits();
    let attempt = AttemptId::new("public-failure-source");
    store
        .append_fixture_event(envelope(
            &id,
            "start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let error = rustx_model::error::ModelError {
        kind: rustx_model::error::ModelErrorKind::ProviderError,
        message: "雪".repeat(1000),
        retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
        retry_after_ms: Some(73),
        provider_code: Some("private-provider-code".into()),
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    };
    query_work::capture(&store.lock().unwrap());
    let event = store
        .append_fixture_event(envelope(
            &id,
            &"private-native-id".repeat(100_000),
            Some(attempt.clone()),
            RuntimeEvent::AttemptFailed {
                attempt_id: attempt.clone(),
                error: rustx_events::types::AttemptFailure::Model { error },
            },
        ))
        .unwrap();
    let work = query_work::finish(&store.lock().unwrap());
    assert!(!work.contains_key(&*observation_execution::EXECUTION_FACTS));
    store
        .lock()
        .unwrap()
        .authorizer(Some(|context: rusqlite::hooks::AuthContext<'_>| {
            if matches!(
                context.action,
                rusqlite::hooks::AuthAction::Read {
                    table_name: "entries",
                    column_name: "event_id" | "event_json"
                }
            ) {
                rusqlite::hooks::Authorization::Deny
            } else {
                rusqlite::hooks::Authorization::Allow
            }
        }))
        .unwrap();
    let witness = store.observation_event_witness(2, 2).unwrap().unwrap();
    store
        .lock()
        .unwrap()
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    assert_eq!(witness.sequence, 2);
    assert!(
        witness.event_id.is_none(),
        "metadata seek never hydrates an enormous original Event ID"
    );
    assert!(serde_json::to_vec(&witness).unwrap().len() <= 16_384);
    let receipt = event.observation.native_batch().unwrap();
    assert!(receipt.failure_deferred);
    assert_eq!(receipt.failure_sequence, Some(2));
    assert!(receipt.failure_readable_end > 3000);
    let cold = observation_execution::summary_at_sequence(&store.lock().unwrap(), 2)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.failure, cold.failure);
    assert_eq!(receipt.failure_readable_end, cold.failure_readable_end);
    assert_eq!(receipt.failure_deferred, cold.failure_deferred);
    let failure = serde_json::to_string(receipt.failure.as_ref().unwrap()).unwrap();
    assert!(!failure.contains("provider_code") && !failure.contains("private-provider-code"));
    let chunk = store
        .observation_failure_value_read(&attempt, 2, 0, 65_536)
        .unwrap();
    assert!(chunk.next_offset.is_none());
    let failure: serde_json::Value = serde_json::from_slice(&chunk.bytes).unwrap();
    assert_eq!(failure["type"], "model");
    assert_eq!(failure["message"].as_str().unwrap().len(), 3000);
    assert_eq!(failure["retry_after_ms"], "73");
    assert!(failure.get("provider_code").is_none());
    assert!(
        serde_json::to_string(&event)
            .unwrap()
            .contains("private-provider-code"),
        "original native Journal authority is retained, not rewritten by display privacy"
    );
}

#[test]
fn trace_anchor_cursor_and_scoped_endings_match_the_original_journal() {
    use crate::observation::{TraceFactKind as K, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 0, 2, true);
    let cut = store.observation_read_cut().unwrap();
    append_completed_turns(&store, 2, 1, false);
    let read = |scope, kinds, before, ascending, limit| {
        store
            .observation_trace_facts(
                &cut,
                &TraceFactQuery {
                    scope,
                    kinds,
                    before,
                    after: 0,
                    ascending,
                    limit,
                },
            )
            .unwrap()
    };
    let mut kinds = K::anchors();
    kinds.reverse();
    let direct = read(TraceFactScope::All, kinds, None, true, 32);
    assert!(direct.len() > 8);
    let mut before = None;
    let mut pages = Vec::new();
    loop {
        let page = read(TraceFactScope::All, K::anchors(), before, false, 3);
        let Some(last) = page.last() else { break };
        before = Some(last.sequence);
        pages.extend(page);
    }
    pages.reverse();
    assert_eq!(pages, direct);
    let terminals = K::ALL
        .into_iter()
        .filter(|kind| !kind.is_anchor())
        .collect::<Vec<_>>();
    let all = read(TraceFactScope::All, terminals.clone(), None, false, 32);
    for anchor in &direct {
        let owned = read(
            TraceFactScope::Owner {
                anchor_sequence: anchor.sequence,
            },
            terminals.clone(),
            None,
            false,
            32,
        );
        let expected = all
            .iter()
            .filter(|fact| fact.owner_anchor == Some(anchor.sequence))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(owned, expected);
    }
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [direct[0].sequence],
        )
        .unwrap();
    assert!(
        store
            .observation_trace_facts(
                &cut,
                &TraceFactQuery {
                    scope: TraceFactScope::All,
                    kinds: K::anchors(),
                    before: None,
                    after: 0,
                    ascending: true,
                    limit: 1,
                }
            )
            .is_err()
    );
}
