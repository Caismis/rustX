use super::query_work::{self, HISTORY_SIZES, Work};
use super::test_support::*;
use super::*;

use chrono::Utc;
use rusqlite::params;
use std::collections::BTreeMap;

fn rebind(snapshot: &mut RequestSnapshot, attempt: &str) {
    snapshot.identity.attempt_id = AttemptId::new(attempt);
    snapshot.request_id = snapshot.identity.request_id();
    snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
}

pub fn freeze_native_input(store: &Session, snapshot: &mut RequestSnapshot) {
    let history = store.projected_history().unwrap();
    snapshot.history_cut = history.cut;
    let request = rustx_model::types::ModelRequest {
        response_schema: None,
        response_byte_limit: None,
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        continuation_source: None,
        images: snapshot.images.clone(),
        invocation: snapshot.invocation.clone(),
        messages: history.messages,
        tools: snapshot.tool_definitions.clone(),
        effective_system_prompt: snapshot.effective_system_prompt.clone(),
        continuation: snapshot.continuation.clone(),
    };
    snapshot
        .freeze_selected_input(store.conversation_id(), &request, &history.input_manifest)
        .unwrap();
}

pub fn history(size: usize) -> Session {
    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let mut snapshot =
        progress_request_snapshot("seed", "1", 0, store.load_head().unwrap().revision, vec![]);
    freeze_native_input(&store, &mut snapshot);
    for ordinal in 0..size {
        rebind(&mut snapshot, &format!("history-{ordinal:06}"));
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        complete_fixture_request(&store, &snapshot.identity);
        response_complete(&store, &snapshot.identity.attempt_id);
    }
    let messages = (0..size)
        .map(|ordinal| user_message(&format!("message-{ordinal:06}"), "bounded"))
        .collect::<Vec<_>>();
    store.append_canonical_batch(&messages).unwrap();
    let mut snapshot =
        progress_request_snapshot("warm", "1", 0, store.load_head().unwrap().revision, vec![]);
    freeze_native_input(&store, &mut snapshot);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    complete_fixture_request(&store, &snapshot.identity);
    response_complete(&store, &snapshot.identity.attempt_id);
    store
}

fn select_fixed_seed(store: &Session) {
    select_seed(store, "seed");
}

fn select_seed(store: &Session, seed: &str) {
    use crate::projection::ProjectionCommitInput;
    use rustx_identity::{CheckpointId, CompactionOperationId};
    use rustx_model::context::checkpoint::{
        CheckpointCandidate, CheckpointItem, CheckpointMessage,
    };
    use rustx_model::projected::CanonicalMessageRef;
    use rustx_transcript::runtime::cancellation::CancellationSignal;
    use rustx_transcript::runtime::types::{TokenMeasurement, TokenMeasurementSource};

    let operation_id = CompactionOperationId::new("fixed-selection");
    let cut = store.compaction_resource_cut().unwrap();
    let candidate = CheckpointCandidate {
        checkpoint_id: CheckpointId::new("fixed-selection"),
        expected_head: None,
        base_frontier: cut.ledger,
        read_cut: cut,
        items: vec![CheckpointItem {
            message: CheckpointMessage::Original(CanonicalMessageRef::of(
                store.conversation_id(),
                &user_message(seed, "seed"),
            )),
            call_sources: vec![],
            result_call: None,
        }]
        .try_into()
        .unwrap(),
        prefix_coverage: None,
        summary_metadata: None,
        summary_generation: None,
    };
    store
        .commit_projection(ProjectionCommitInput {
            direct: crate::DirectDeclarations::default(),
            code_mode: None,
            prefix_proof: None,
            grant: CancellationSignal::new()
                .authorize_compaction_commit(operation_id.clone())
                .unwrap(),
            operation_id,
            candidate,
            owner: store.projection_owner(None).unwrap(),
            tokens_before: TokenMeasurement {
                input_tokens: 100,
                source: TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 10,
            occupancy: None,
            turn_id: None,
            timestamp: Utc::now(),
        })
        .unwrap();
    assert_eq!(store.projected_history().unwrap().messages.len(), 1);
}

#[test]
fn bounded_work_message_windows_are_flat_at_old_and_current_cuts() {
    let mut samples = [vec![], vec![], vec![]];
    for size in HISTORY_SIZES {
        let store = history(size);
        let connection = store.lock().unwrap();
        for (index, (after, through)) in [(0, 16), (16, 24), (size - 8, size)]
            .into_iter()
            .enumerate()
        {
            let work = query_work::measure(
                &connection,
                observation::MESSAGE_HEADERS_SQL,
                params![after, through],
            );
            assert_eq!(work.rows, if index == 0 { 16 } else { 8 });
            samples[index].push((size, work));
        }
    }
    for (index, samples) in samples.iter().enumerate() {
        query_work::assert_flat(samples, 250, if index == 0 { 16 } else { 8 }, 16 * 16_384);
    }
}

#[test]
fn bounded_work_actual_warm_request_and_tool_turn_sql() {
    assert_warm_request_and_tool_turn_sql(false);
}

#[test]
fn request_history_extends_the_committed_working_set_without_reloading_its_frontier() {
    let store = store();
    store
        .initialize(&[user_message("first", "original")])
        .unwrap();
    store.projected_history().unwrap();
    store
        .append_canonical(&user_message("second", "next"))
        .unwrap();
    store.begin_query_work();
    let selected = store.request_history(SurfaceRevision::new(2)).unwrap();
    let work = store.finish_query_work();
    assert!(!work.keys().any(|sql| sql.contains("surface_revision")));
    let actual = store.projected_history().unwrap();
    assert_eq!(selected.cut, actual.cut);
    assert_eq!(selected.input_manifest, actual.input_manifest);
    assert_eq!(selected.messages.len(), 2);
    assert!(store.request_history(SurfaceRevision::new(3)).is_err());
}

#[test]
fn projected_history_reads_only_new_messages_after_the_checkpoint() {
    let store = store();
    store
        .initialize(&[
            user_message("first", "original"),
            user_message("second", "retained"),
        ])
        .unwrap();
    commit_non_contiguous_checkpoint(&store, "checkpoint", 0, 0..1, "summary");
    store
        .append_canonical(&user_message("three", "one more"))
        .unwrap();
    let initial = store.projected_history().unwrap();
    let read = || {
        store.begin_query_work();
        let history = store.projected_history().unwrap();
        let reads: Vec<_> = store
            .finish_query_work()
            .into_iter()
            .filter(|(sql, _)| sql.contains("FROM canonical_messages"))
            .map(|(_, (calls, rows, _))| (calls, rows))
            .collect();
        (history.input_manifest, reads)
    };
    let (unchanged, work) = read();
    assert_eq!(initial.input_manifest, unchanged);
    assert_eq!(work, []);
    let next = user_message("four", "next");
    store.append_canonical(&next).unwrap();
    let (extended, work) = read();
    assert_eq!(work, [(1, 1)]);
    let expected = unchanged.append(
        store.conversation_id(),
        &rustx_model::input::ModelInputMessage::Canonical(next),
    );
    assert_eq!(extended, expected);
}

#[test]
fn bounded_work_actual_warm_turn_sql_calls_are_flat_with_fixed_selected_input() {
    assert_warm_request_and_tool_turn_sql(true);
}

fn assert_warm_request_and_tool_turn_sql(fixed_selection: bool) {
    use super::observation::tests::inspection::{
        inspection_assistant, inspection_request_snapshot, inspection_result,
    };
    let mut samples = Vec::new();
    for size in HISTORY_SIZES.map(|size| size * 2) {
        let store = history(size);
        if fixed_selection {
            select_fixed_seed(&store);
        }
        let mut request = inspection_request_snapshot(&store, 0, "fixed definition");
        freeze_native_input(&store, &mut request);
        store.open_request_turn(&request).unwrap();
        query_work::capture(&store.lock().unwrap());
        store
            .commit_model_turn_start(&[], &request, Utc::now())
            .unwrap();
        let (_, event, _) = inspection_assistant(&store, &request);
        inspection_result(&store, &request);
        let cut = store.observation_read_cut().unwrap();
        let page = observation::messages(
            &store.lock().unwrap(),
            store.conversation_id(),
            &cut,
            None,
            8,
        )
        .unwrap();
        assert_eq!(page.headers.len(), 8);
        store.read_events(Some(event.sequence - 1), 1).unwrap();
        let headers = query_work::measure(
            &store.lock().unwrap(),
            request::SNAPSHOT_HEADERS_SQL,
            params![event.sequence - 2, 1],
        );
        assert_eq!(headers.rows, 1);
        store
            .message_append_revision(&request.provisional_message_id)
            .unwrap();
        samples.push((size, query_work::finish(&store.lock().unwrap())));
    }
    let first = &samples[0].1;
    assert!(
        first
            .keys()
            .any(|sql| sql.starts_with("INSERT INTO entries"))
    );
    assert!(
        first
            .keys()
            .any(|sql| sql.starts_with("INSERT INTO entries"))
    );
    for (size, statements) in &samples {
        for (sql, work) in statements {
            let baseline = first
                .get(sql)
                .unwrap_or_else(|| panic!("new statement at {size}: {sql}"));
            assert_eq!(work.sorts, 0, "sort at {size}: {sql}");
            assert_eq!(work.automatic, 0, "automatic index at {size}: {sql}");
            if fixed_selection {
                assert_eq!(work.calls, baseline.calls, "SQL calls at {size}: {sql}");
            }
            assert!(
                work.steps <= baseline.steps + 16,
                "history {size}, VM {} -> {}: {sql}",
                baseline.steps,
                work.steps
            );
            assert!(
                work.scans <= baseline.scans + 2,
                "history {size}, scan {} -> {}: {sql}",
                baseline.scans,
                work.scans
            );
        }
        assert_eq!(
            statements.len(),
            first.len(),
            "statement coverage at {size}"
        );
    }
    for (sql, work) in first {
        println!(
            "{} VM steps, {} scans, {} calls: {sql}",
            work.steps, work.scans, work.calls
        );
    }
}

#[test]
fn bounded_work_cut_and_scoped_heads_do_not_scan_unrelated_history() {
    let mut samples: BTreeMap<&str, Vec<(usize, Work)>> = BTreeMap::new();
    for size in HISTORY_SIZES {
        let store = history(size);
        let connection = store.lock().unwrap();
        let work = query_work::measure(&connection, reading::CUT_SQL, []);
        samples.entry("read cut").or_default().push((size, work));
        for (name, sql) in [
            ("execution", &*observation_execution::EXECUTION_FACTS),
            ("members", &*reading::attempt_facts::LINEAGE),
        ] {
            samples.entry(name).or_default().push((
                size,
                query_work::measure(&connection, sql, params!["absent", size]),
            ));
        }
    }
    for (name, samples) in samples {
        println!("{name}: {samples:?}");
        let max_steps = if name == "execution" { 430 } else { 300 };
        query_work::assert_flat(&samples, max_steps, 1, 100_000);
    }
}

#[test]
fn bounded_work_sparse_activity_and_transcript_anchor_at_old_cuts() {
    use chrono::TimeZone;
    let mut activity = vec![];
    let mut anchors = vec![];
    for size in HISTORY_SIZES {
        let store = store();
        let mut first = user_message("first", "first");
        let MessageBlock::User(user) = &mut first else {
            unreachable!()
        };
        user.timestamp = Some(Utc.timestamp_opt(10, 900).unwrap());
        store.initialize(&[first]).unwrap();
        let old_cut = store.observation_read_cut().unwrap();
        let hidden = (0..size)
            .map(|ordinal| request_context_message(&format!("hidden-{ordinal}"), "hidden"))
            .collect::<Vec<_>>();
        store.append_canonical_batch(&hidden).unwrap();
        let later = (0..size)
            .map(|ordinal| {
                let mut message = user_message(&format!("later-{ordinal}"), "later");
                let MessageBlock::User(user) = &mut message else {
                    unreachable!()
                };
                user.timestamp = Some(Utc.timestamp_opt(10, 950).unwrap());
                message
            })
            .collect::<Vec<_>>();
        store.append_canonical_batch(&later).unwrap();
        let connection = store.lock().unwrap();
        activity.push((
            size,
            query_work::measure(
                &connection,
                canonical::HUMAN_ACTIVITY_SQL,
                [old_cut.ledger_through],
            ),
        ));
        anchors.push((
            size,
            query_work::measure(
                &connection,
                observation_projection::INHERITED_TRANSCRIPT_ANCHOR_SQL,
                [size + 1],
            ),
        ));
        let anchor: u64 = connection
            .query_row(
                observation_projection::INHERITED_TRANSCRIPT_ANCHOR_SQL,
                [size + 1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(anchor, old_cut.read.transcript);
        drop(connection);
        let mut expected = Utc.timestamp_opt(10, 950).unwrap();
        for (ordinal, (seconds, nanos)) in [(9, 999), (10, 800), (10, 999), (11, 0)]
            .into_iter()
            .enumerate()
        {
            let time = Utc.timestamp_opt(seconds, nanos).unwrap();
            let mut message = user_message(&format!("timed-{ordinal}"), "time");
            let MessageBlock::User(user) = &mut message else {
                unreachable!()
            };
            user.timestamp = Some(time);
            store.append_canonical(&message).unwrap();
            expected = expected.max(time);
            let cut = store.observation_read_cut().unwrap();
            assert_eq!(
                canonical::complete_canonical_scalars(&store.lock().unwrap(), &cut)
                    .unwrap()
                    .human_activity_at,
                Some(expected)
            );
            assert_eq!(
                canonical::complete_canonical_scalars(&store.lock().unwrap(), &old_cut)
                    .unwrap()
                    .human_activity_at,
                Some(Utc.timestamp_opt(10, 900).unwrap())
            );
        }
    }
    query_work::assert_flat(&activity, 40, 1, 16);
    query_work::assert_flat(&anchors, 40, 1, 8);
}

#[test]
fn bounded_work_projection_owner_seeks_past_a_long_unrelated_tail() {
    let mut found = vec![];
    let mut absent = vec![];
    for size in HISTORY_SIZES {
        let store = store();
        let attempt = AttemptId::new("owner");
        let start = store
            .append_fixture_event(envelope(
                store.conversation_id(),
                "start",
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .unwrap();
        let connection = store.lock().unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(2) UNION ALL SELECT x+1 FROM n WHERE x<=?1) INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,event_json,id,context,kind,at) SELECT x,'unrelated-'||x,rustx_conversation(),'time','{\"type\":\"unrelated\"}',(SELECT coalesce(max(id),0) FROM entries)+x,0,'test_journal',0 FROM n", [size]).unwrap();
        found.push((
            size,
            query_work::measure(
                &connection,
                projection::OWNER_KIND_SQL,
                [event_kind_key::parameter("attempt_started")],
            ),
        ));
        absent.push((
            size,
            query_work::measure(
                &connection,
                projection::OWNER_KIND_SQL,
                [event_kind_key::parameter("attempt_failed")],
            ),
        ));
        let owner = projection::owner(&connection, Some(&attempt)).unwrap();
        assert_eq!(owner.transition_sequence, start.sequence);
        assert_eq!(owner.attempt_id.as_ref(), Some(&attempt));
        assert!(projection::owner(&connection, None).is_err());
    }
    query_work::assert_flat(&found, 40, 1, 4096);
    query_work::assert_flat(&absent, 20, 0, 0);
}

#[test]
fn bounded_work_message_pages_preserve_cuts_gaps_and_wrong_kinds() {
    let store = store();
    let messages = (0..64)
        .map(|i| user_message(&format!("m-{i}"), "body"))
        .collect::<Vec<_>>();
    store.initialize(&messages).unwrap();
    let old = store.observation_read_cut().unwrap();
    store
        .append_canonical(&user_message("future", "future"))
        .unwrap();
    for requested in [1, 8, 32] {
        for offset in [0, 17, 63, 64] {
            let page = observation::messages(
                &store.lock().unwrap(),
                store.conversation_id(),
                &old,
                Some(offset),
                requested,
            )
            .unwrap();
            let end = 64.min(offset + requested as u64);
            assert_eq!(
                page.headers
                    .iter()
                    .map(|h| h.ledger_position.unwrap())
                    .collect::<Vec<_>>(),
                ((offset + 1)..=end).collect::<Vec<_>>()
            );
            assert_eq!(page.total, 64);
            assert_eq!(page.next_offset, (end < 64).then_some(end));
        }
    }
    for damage in [
        "UPDATE entries SET header_json=NULL WHERE message_ordinal=20",
        "UPDATE entries SET header_json=CAST(json_set(header_json,'$.ledger_position',40) AS BLOB) WHERE message_ordinal=20",
        "UPDATE entries SET header_json=X'7b' WHERE message_ordinal=20",
    ] {
        let connection = store.lock().unwrap();
        connection.execute_batch("SAVEPOINT damage").unwrap();
        connection.execute_batch(damage).unwrap();
        assert!(
            observation::messages(&connection, store.conversation_id(), &old, Some(17), 8).is_err()
        );
        connection
            .execute_batch("ROLLBACK TO damage; RELEASE damage")
            .unwrap();
    }
    let connection = store.lock().unwrap();
    let plan = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            observation::MESSAGE_HEADERS_SQL
        ))
        .unwrap()
        .query_map(params![17, 25], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(plan.contains("entries_message_ordinal"), "{plan}");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    connection
        .execute_batch("DROP INDEX entries_message_ordinal")
        .unwrap();
    assert!(
        connection
            .prepare(observation::MESSAGE_HEADERS_SQL)
            .is_err(),
        "the range access path is mandatory"
    );
}

#[test]
fn bounded_work_append_revision_uses_canonical_metadata_and_survives_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    store
        .append_canonical(&request_context_message("hidden", "hidden"))
        .unwrap();
    store
        .append_canonical(&user_message("visible", "visible"))
        .unwrap();
    let ids = ["seed", "hidden", "visible", "absent"];
    let expected: Vec<_> = ids
        .iter()
        .map(|id| store.message_append_revision(&MessageId::new(*id)).unwrap())
        .collect();
    for (id, actual) in ids.iter().zip(&expected) {
        let original: Option<u64> = store
            .lock()
            .unwrap()
            .query_row(
                "SELECT message_ordinal FROM entries WHERE message_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(actual.map(SurfaceRevision::get), original);
    }
    assert!(expected[2].is_some());
    assert_eq!(expected[3], None);
    drop(store);
    let store = Session::open_existing(conversation, &path).unwrap();
    for (id, expected) in ids.into_iter().zip(expected) {
        assert_eq!(
            store.message_append_revision(&MessageId::new(id)).unwrap(),
            expected
        );
    }
}

#[test]
fn bounded_work_recovery_only_reads_active_output_chunks() {
    let mut samples = Vec::new();
    for size in HISTORY_SIZES {
        let store = store();
        store.initialize(&[]).unwrap();
        let connection = store.lock().unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO entries(kind,context,at,record) SELECT 'message',1,0,json_object('ordinal',x) FROM n", [size]).unwrap();
        query_work::capture(&connection);
        drop(connection);
        assert_eq!(
            store.load_unsettled_publication_streams().unwrap(),
            [] as [crate::stream::PublicationStreamStart; 0]
        );
        let statements = query_work::finish(&store.lock().unwrap());
        assert_eq!(statements.len(), 1);
        let (sql, work) = statements.first_key_value().unwrap();
        assert!(sql.contains("FROM output_chunks"));
        assert_eq!(work.calls, 1);
        assert_eq!(work.automatic, 0);
        samples.push((
            size,
            query_work::Work {
                steps: work.steps,
                scans: work.scans,
                sorts: work.sorts,
                rows: work.rows,
                bytes: 0,
            },
        ));
    }
    query_work::assert_flat(&samples, 100, 1, 8);
}

#[test]
fn bounded_work_cold_tail_resource_sql_reads_only_the_selected_page() {
    use {
        crate::context_resources::ResourceLimits, rustx_model::context::resources::LedgerFrontier,
    };
    let mut samples = vec![];
    for size in HISTORY_SIZES {
        let store = store();
        store
            .initialize(
                &(0..size)
                    .map(|i| user_message(&format!("cold-{i:06}"), "fixed body"))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let cut = store.compaction_resource_cut().unwrap();
        query_work::capture(&store.lock().unwrap());
        let page = compaction_resources::messages(
            &store.lock().unwrap(),
            store.conversation_id(),
            &cut,
            LedgerFrontier((size - 8) as u64),
            None,
            ResourceLimits::default(),
        )
        .unwrap();
        assert_eq!(page.rows.len(), 8);
        assert!(page.bytes < 4096);
        samples.push((size, query_work::finish(&store.lock().unwrap())));
    }
    let baseline = &samples[0].1;
    for (history, statements) in &samples {
        for (sql, work) in statements {
            assert_eq!(work.steps, baseline[sql].steps, "history {history}: {sql}");
            assert_eq!(work.sorts, 0, "history {history}: {sql}");
            assert_eq!(work.automatic, 0, "history {history}: {sql}");
            assert_eq!(work.calls, baseline[sql].calls, "history {history}: {sql}");
        }
    }
}

#[test]
fn bounded_work_projection_owner_preserves_every_terminal_kind_and_latest_transition() {
    use rustx_events::types::{AttemptFailure, AttemptLimit};
    use rustx_transcript::model::finish::ModelFinishReason;
    use rustx_transcript::runtime::types::{CancellationReason, RuntimeError};
    let store = store();
    let attempt = AttemptId::new("owner");
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    for event in [
        RuntimeEvent::AttemptCompleted {
            attempt_id: attempt.clone(),
            finish_reason: ModelFinishReason::Stop,
        },
        RuntimeEvent::AttemptCancelled {
            attempt_id: attempt.clone(),
            reason: CancellationReason::UserRequested,
        },
        RuntimeEvent::AttemptTimedOut {
            attempt_id: attempt.clone(),
        },
        RuntimeEvent::AttemptLimitExceeded {
            attempt_id: attempt.clone(),
            limit: AttemptLimit::MaxToolCalls,
        },
        RuntimeEvent::AttemptFailed {
            attempt_id: attempt.clone(),
            error: AttemptFailure::Runtime {
                error: RuntimeError::Internal {
                    message: "failed".into(),
                },
            },
        },
    ] {
        let mut event = envelope(
            store.conversation_id(),
            "start",
            Some(attempt.clone()),
            event,
        );
        event.sequence = 1;
        connection
            .execute(
                "UPDATE entries SET event_json=?1,kind=?2,kind_code=?3 WHERE wire_sequence=1",
                params![
                    serde_json::to_string(&event.event).unwrap(),
                    observation_event::native_kind(&event.event),
                    event_kind_key::code_for_event(&event.event),
                ],
            )
            .unwrap();
        let owner = projection::owner(&connection, None).unwrap();
        assert_eq!(owner.transition_sequence, 1);
        assert_eq!(owner.attempt_id, None);
        assert!(projection::owner(&connection, Some(&attempt)).is_err());
    }
    let mut event = envelope(
        store.conversation_id(),
        "later",
        Some(attempt.clone()),
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt.clone(),
        },
    );
    event.sequence = 2;
    connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,kind_code,at) VALUES(2,'later',?1,'2026-01-01T00:00:00Z',?2,?3,(SELECT coalesce(max(id),0) FROM entries)+2,0,'attempt_started',2,0)", params![store.conversation_id().as_str(), attempt.as_str(), serde_json::to_string(&event.event).unwrap()]).unwrap();
    assert_eq!(
        projection::owner(&connection, Some(&attempt))
            .unwrap()
            .transition_sequence,
        2
    );
}

#[test]
fn bounded_work_message_probe_reproduces_and_rejects_the_old_scan_sort_plan() {
    let mut current = vec![];
    let mut previous = 0;
    for size in HISTORY_SIZES {
        let store = store();
        store
            .initialize(
                &(0..size)
                    .map(|i| user_message(&format!("probe-{i:06}"), "body"))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let connection = store.lock().unwrap();
        let old = query_work::measure(
            &connection,
            "SELECT header_json FROM entries WHERE message_ordinal+0>?1 AND message_ordinal+0<=?2 AND header_json IS NOT NULL ORDER BY message_ordinal+0 LIMIT ?3",
            params![size - 8, size, 8],
        );
        let new = query_work::measure(
            &connection,
            observation::MESSAGE_HEADERS_SQL,
            params![size - 8, size],
        );
        assert_eq!(old.rows, 8);
        assert_eq!(
            old.sorts, 1,
            "negative control must reproduce the original planner defect"
        );
        assert!(old.steps > previous);
        previous = old.steps;
        assert_eq!(new.rows, 8);
        println!("message history {size}: old {old:?}; new {new:?}");
        current.push((size, new));
    }
    query_work::assert_flat(&current, 100, 8, 8 * 16_384);
}

#[test]
fn bounded_work_workflow_tool_parent_seeks_kind_without_a_turn_prefix_gap() {
    let mut samples = vec![];
    for size in HISTORY_SIZES {
        let store = store();
        let connection = store.lock().unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<=?1) INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,turn_id,event_json,id,context,kind,kind_code,at) SELECT x,'tool-parent-'||x,rustx_conversation(),'time','attempt',CAST(x AS TEXT),json_object('type','tool_execution_failed','tool_call_id','reused'),(SELECT coalesce(max(id),0) FROM entries)+x,0,'tool_execution_failed',15,0 FROM n", [size]).unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<=?1) INSERT INTO tool_call_refs(conversation_id,call_id,attempt_key,turn_key,kind_code,wire_sequence) SELECT rustx_conversation_row(),'reused','t:attempt','n:'||x,15,x FROM n", [size]).unwrap();
        let empty = query_work::measure(
            &connection,
            workflow_trace::TOOL_START_SQL,
            params!["reused", "attempt", size],
        );
        assert_eq!(empty.rows, 0);
        samples.push((size, empty));
        connection.execute("UPDATE entries SET event_json=json_set(event_json,'$.type','tool_execution_started'),kind='tool_execution_started',kind_code=13 WHERE wire_sequence IN (1,2)", []).unwrap();
        connection.execute("UPDATE tool_call_refs SET kind_code=13 WHERE wire_sequence IN (1,2)", []).unwrap();
        let ambiguous = query_work::measure(
            &connection,
            workflow_trace::TOOL_START_SQL,
            params!["reused", "attempt", size],
        );
        assert_eq!(ambiguous.rows, 2);
        assert_eq!(ambiguous.sorts, 0);
        assert!(ambiguous.steps < 60);
    }
    query_work::assert_flat(&samples, 40, 0, 0);
}

#[test]
fn bounded_work_turn_outline_checks_page_evidence_once() {
    let store = store();
    for index in 0..8 {
        let attempt = response_start(&store, &format!("outline-{index}"));
        response_complete(&store, &attempt);
    }
    query_work::capture(&store.lock().unwrap());
    let page = store.observation_turns(None, Some(0), 8).unwrap();
    let work = query_work::finish(&store.lock().unwrap());
    assert_eq!(page.turns.len(), 8);
    let cut = &page.cut;
    let owner = &cut.conversation_id;
    for turn in &page.turns {
        let id = crate::reading::ConversationTurnId {
            conversation_id: owner.clone(),
            attempt_id: turn.id.attempt_id.clone().unwrap(),
        };
        let single = store
            .read_transaction(|tx| observation_turn::selected(tx, owner, cut, turn.ordinal))
            .unwrap();
        let by_id = store
            .read_transaction(|tx| observation_turn::by_identity(tx, owner, cut, &id))
            .unwrap();
        assert_eq!(&single, turn);
        assert_eq!(&by_id, turn);
    }
    let calls = |fragment: &str| {
        work.iter()
            .filter(|(sql, _)| sql.contains(fragment))
            .map(|(_, execution)| execution.calls)
            .sum::<usize>()
    };
    assert_eq!(calls("SELECT COALESCE((SELECT turn_ordinal FROM turns"), 1);
    assert_eq!(calls("ORDER BY provenance_ordinal"), 2);
    assert_eq!(calls("turn_anchors"), 8);
}

#[test]
fn bounded_work_turn_prompt_seeks_exact_owner_and_old_cut() {
    let mut winners = vec![];
    let mut missing = vec![];
    for size in HISTORY_SIZES {
        let store = store();
        let connection = store.lock().unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,kind,kind_code,id,context,at) SELECT x,'prompt-'||x,rustx_conversation(),'time','chosen','{}','inbound_turn_adopted',1,(SELECT coalesce(max(id),0) FROM entries)+x,0,0 FROM n", [size]).unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO turn_prompts(conversation_id,attempt_key,wire_sequence,prompt_ordinal) SELECT rustx_conversation_row(),'t:chosen',x,1 FROM n", [size]).unwrap();
        let winner = query_work::measure(
            &connection,
            reading::TURN_PROMPT_SQL,
            params!["chosen", size],
        );
        assert_eq!(winner.rows, 1);
        assert_eq!(winner.bytes, 8);
        winners.push((size, winner));
        connection
            .execute(
                "UPDATE entries SET attempt_id='other' WHERE wire_sequence<?1",
                [size],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE turn_prompts SET attempt_key='t:other' WHERE wire_sequence<?1",
                [size],
            )
            .unwrap();
        let earlier = query_work::measure(
            &connection,
            reading::TURN_PROMPT_SQL,
            params!["chosen", size - 1],
        );
        assert_eq!(earlier.rows, 0);
        missing.push((size, earlier));
        let found: u64 = connection
            .query_row(reading::TURN_PROMPT_SQL, params!["chosen", size], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(found, 1);
    }
    query_work::assert_flat(&winners, 100, 1, 8);
    query_work::assert_flat(&missing, 100, 0, 0);
}

#[test]
fn bounded_work_new_reads_preserve_typed_cancellation_and_rollback() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::cell::Cell;

    thread_local! {
        static TARGET: Cell<Option<&'static str>> = const { Cell::new(None) };
        static INTERRUPT: Cell<bool> = const { Cell::new(false) };
    }
    fn arm_interrupt(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            TARGET.with(|target| {
                if target
                    .get()
                    .is_some_and(|text| statement.sql().contains(text))
                {
                    target.set(None);
                    INTERRUPT.with(|pending| pending.set(true));
                }
            });
        }
    }

    let store = store();
    store.initialize(&[user_message("seed", "seed")]).unwrap();
    let mut request = progress_request_snapshot(
        "cancelled-read",
        "1",
        0,
        store.load_head().unwrap().revision,
        vec![],
    );
    freeze_native_input(&store, &mut request);
    store.open_request_turn(&request).unwrap();
    store
        .commit_model_turn_start(&[], &request, Utc::now())
        .unwrap();
    let mut connection = store.lock().unwrap();
    TARGET.with(|value| value.set(Some("rustx_content_digest(resolved_message_json)")));
    connection.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(arm_interrupt));
    connection
        .progress_handler(1, Some(|| INTERRUPT.with(|pending| pending.replace(false))))
        .unwrap();
    let read = request::snapshot::load_request_snapshot(
        &connection,
        store.conversation_id(),
        &request.request_id,
    );
    assert!(TARGET.with(|value| value.get().is_none()));
    assert_eq!(read.unwrap_err(), StoreError::OperationCancelled);
    let transaction = connection.transaction().unwrap();
    TARGET.with(|value| value.set(Some(canonical::HUMAN_ACTIVITY_SQL)));
    let result = crate::sqlite::canonical::ledger::append(
        &mut super::journal::read_tail(&transaction, store.conversation_id()).unwrap(),
        &crate::sqlite::WriteTx::detached(&transaction),
        store.conversation_id(),
        &user_message("cancelled", "cancelled"),
        canonical::ledger::Origin::Plain,
    );
    transaction.trace_v2(TraceEventCodes::empty(), None);
    transaction
        .progress_handler(0, None::<fn() -> bool>)
        .unwrap();
    assert!(TARGET.with(|value| value.get().is_none()));
    assert_eq!(result.unwrap_err(), StoreError::OperationCancelled);
    transaction.rollback().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(message_ordinal) FROM entries", [], |row| row
                .get::<_, u64>(
                0
            ))
            .unwrap(),
        1
    );
}

fn seed_history(store: &Session, size: u64) -> u64 {
    let turns = size / 10;
    let messages = (turns..size)
        .map(|i| user_message(&format!("history-{i:06}"), "past"))
        .collect::<Vec<_>>();
    store.append_canonical_batch(&messages).unwrap();
    for i in 0..turns {
        let attempt = response_start(store, &format!("{i:06}"));
        response_message(store, &attempt, &format!("answer-{i:06}"));
        response_complete(store, &attempt);
    }
    turns
}

#[test]
#[ignore = "builds 111000 history messages"]
fn history_depth_work() {
    use crate::sqlite::tree::BranchCommit::Fixture;
    let mut baseline = BTreeMap::new();
    let mut failures = Vec::new();
    for size in [1_000, 10_000, 100_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let root = ConversationId::generate();
        let mut store = Session::open(root.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let turns = seed_history(&store, size);
        let mut retained = size;
        for depth in 0..=20 {
            let measure = [0, 5, 20].contains(&depth);
            if measure {
                retained += 1;
                let seed = format!("seed-{depth}");
                store
                    .append_canonical(&user_message(&seed, "seed"))
                    .unwrap();
                select_seed(&store, &seed);
            }
            let selected = user_message(&format!("edit-{depth:02}"), "before");
            store.append_canonical(&selected).unwrap();
            let child = ConversationId::generate();
            let revision = store.observation_read_cut().unwrap().surface_revision;
            if measure {
                let mut finish = |label| {
                    let work = store.finish_query_work();
                    let (calls, rows, steps) = work
                        .values()
                        .fold((0, 0, 0), |(c, r, s), v| (c + v.0, r + v.1, s + v.2));
                    let (sql, worst) = work.iter().max_by_key(|(_, v)| v.2).unwrap();
                    eprintln!(
                        "size={size} depth={depth} {label} calls={calls} rows={rows} steps={steps} max={} {:?}",
                        worst.2,
                        sql.chars().take(100).collect::<String>()
                    );
                    let first = baseline.entry((depth, label)).or_insert(steps);
                    if steps > *first * 2 {
                        failures.push((size, depth, label, steps));
                    }
                };
                store.begin_query_work();
                crate::recovery::attach(
                    &store,
                    &rustx_transcript::runtime::types::SystemClock,
                    &[],
                    true,
                )
                .unwrap();
                finish("recovery");
                let work = store.open_work().unwrap();
                assert_eq!(store.observation_read_cut().unwrap().read.pending_total, 0);
                assert!(work.task.is_none());
                store.begin_query_work();
                let page = store.observation_turns(None, Some(0), 64).unwrap();
                finish("page");
                assert_eq!(page.total, turns);
                assert_eq!(page.turns.len(), 64);
                for (i, turn) in page.turns.iter().enumerate() {
                    assert_eq!(turn.id.conversation_id, root);
                    assert_eq!(
                        turn.id.attempt_id,
                        Some(AttemptId::new(format!("response-{i:06}")))
                    );
                    assert_eq!(turn.ordinal, i as u64 + 1);
                }
                let operation = format!("edit-op-{depth}");
                let mut input = draft("edited");
                input.correlation = Some(operation.clone());
                store.begin_query_work();
                let anchor = store
                    .read_branch_anchor(revision, selected.id(), false)
                    .unwrap();
                assert_eq!(anchor.retained, retained);
                let receipt =
                    Session::commit_branch(&path, &child, &anchor, Fixture(Some(Box::new(input))))
                        .unwrap()
                        .unwrap();
                finish("edit");
                assert_eq!(
                    store.branch_child(&operation).unwrap(),
                    Some((child.clone(), receipt.message_id, receipt.sequence))
                );
            } else {
                let anchor = store
                    .read_branch_anchor(revision, selected.id(), false)
                    .unwrap();
                Session::commit_branch(&path, &child, &anchor, Fixture(None)).unwrap();
            }
            store = Session::open(child, &path).unwrap();
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
