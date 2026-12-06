use crate::observation::EnvelopeNativeObservation;
use crate::sqlite::test_support::{response_complete, response_message, response_start};

pub fn count_event_writes(store: &SqliteConversationStore) -> Arc<Mutex<(usize, usize)>> {
    let counts = Arc::new(Mutex::new((0, 0)));
    let observed = Arc::clone(&counts);
    let wire_column = store.lock().unwrap().query_row(
        "SELECT cid FROM pragma_table_xinfo('entries') WHERE name='wire_sequence'",
        [], |row| row.get::<_, i32>(0),
    ).unwrap();
    // This fresh fixture has no retained read caches. Observe physical row
    // operations directly, without a SQL trigger that changes append ordering.
    store
        .lock()
        .unwrap()
        .preupdate_hook(Some(
            move |_: rusqlite::hooks::Action,
                  db: &str,
                  table: &str,
                  change: &rusqlite::hooks::PreUpdateCase| {
                use rusqlite::{hooks::PreUpdateCase, types::ValueRef};
                if db == "main" && table == "entries" {
                    let mut counts = observed.lock().unwrap();
                    match change {
                        PreUpdateCase::Insert(new)
                            if matches!(new.get_new_column_value(wire_column), Ok(ValueRef::Integer(_))) => counts.0 += 1,
                        PreUpdateCase::Update { new_value_accessor: new, .. }
                            if matches!(new.get_new_column_value(wire_column), Ok(ValueRef::Integer(_))) => counts.1 += 1,
                        _ => {}
                    }
                }
            },
        ))
        .unwrap();
    counts
}
fn event_rows(store: &SqliteConversationStore) -> Vec<Vec<rusqlite::types::Value>> {
    let connection = store.lock().unwrap();
    let mut statement = connection
        .prepare("SELECT * FROM entries WHERE wire_sequence IS NOT NULL ORDER BY wire_sequence")
        .unwrap();
    let columns = statement.column_names().iter().enumerate()
        .filter_map(|(index, name)| (*name != "at").then_some(index)).collect::<Vec<_>>();
    statement
        .query_map([], |row| columns.iter().map(|column| row.get(*column)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn prepared_event_insert_materializes_complete_rows_without_transient_updates() {
    let store = store();
    store.initialize(&[]).unwrap();
    let writes = count_event_writes(&store);
    event_insert::take_work();
    let attempt = response_start(&store, "prepared-row");
    let old = event_rows(&store);
    response_message(&store, &attempt, "prepared-row-message");
    response_complete(&store, &attempt);
    assert_eq!(*writes.lock().unwrap(), (3, 0));
    assert_eq!(event_insert::take_work(), (3, 0));
    assert_eq!(event_rows(&store)[0], old[0]);
    let connection = store.lock().unwrap();
    let holes: u64 = connection.query_row("SELECT count(*) FROM entries WHERE observation_owner_holes>0 OR observation_unavailable=1", [], |row|row.get(0)).unwrap();
    assert_eq!(holes, 0);
    drop(connection);
    assert_eq!(
        store.observation_statistics(3).unwrap().completed_responses,
        1
    );
    assert_eq!(store.observation_trace_total(3).unwrap(), 2);
}

#[test]
fn prepared_readonly_domains_avoid_extra_savepoints() {
    let store = store();
    store.initialize(&[]).unwrap();
    take_optional_layout_work();
    let attempt = response_start(&store, "readonly-prepare");
    assert_eq!(take_optional_layout_work(), 0);
    assert_eq!(store.observation_statistics(1).unwrap().turns, 1);
    response_message(&store, &attempt, "readonly-message");
    response_complete(&store, &attempt);
    assert_eq!(store.observation_statistics(3).unwrap().completed_responses, 1);
    assert_eq!(store.observation_trace_total(3).unwrap(), 2);
}

#[test]
fn prepared_event_rows_match_native_first_isolation_at_historical_cuts() {
    let prepared = store();
    let isolated = store();
    for store in [&prepared, &isolated] {
        store.initialize(&[]).unwrap();
    }
    // A real user SQL program deliberately selects native-first ordering.
    isolated.lock().unwrap().execute_batch("CREATE TEMP TRIGGER native_first_probe AFTER INSERT ON entries BEGIN SELECT NEW.wire_sequence; END;").unwrap();
    for store in [&prepared, &isolated] {
        let attempt = response_start(store, "differential-row");
        let mut turn = envelope(
            store.conversation_id(),
            "differential-turn",
            Some(attempt.clone()),
            RuntimeEvent::TurnStarted,
        );
        turn.turn_id = Some(TurnId::new("1"));
        store.append_event(turn).unwrap();
        response_message(store, &attempt, "differential-message");
        store
            .append_event(envelope(
                store.conversation_id(),
                "differential-terminal",
                Some(attempt.clone()),
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt,
                    reason: rustx_types::runtime::types::CancellationReason::UserRequested,
                },
            ))
            .unwrap();
    }
    assert_eq!(event_rows(&prepared), event_rows(&isolated));
    for through in 1..=4 {
        assert_eq!(
            prepared.observation_statistics(through).unwrap(),
            isolated.observation_statistics(through).unwrap()
        );
        for sequence in 1..=through {
            assert_eq!(
                serde_json::to_vec(
                    &prepared
                        .observation_event_witness(sequence, through)
                        .unwrap()
                )
                .unwrap(),
                serde_json::to_vec(
                    &isolated
                        .observation_event_witness(sequence, through)
                        .unwrap()
                )
                .unwrap()
            );
        }
    }
    assert_eq!(
        prepared.load_canonical().unwrap(),
        isolated.load_canonical().unwrap()
    );
}

#[test]
fn prepared_insert_witness_failure_preserves_original_facts() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "constraint-witness");
    let old = event_rows(&store);
    store.lock().unwrap().execute_batch("ALTER TABLE entries ADD COLUMN reject_witness INTEGER CHECK(wire_sequence!=2 OR observation_witness IS NULL);").unwrap();
    event_insert::take_work();
    response_message(&store, &attempt, "constraint-witness-message");
    assert_eq!(event_insert::take_work(), (0, 1));
    let rows = event_rows(&store);
    assert_eq!(&rows[0][..old[0].len()], &old[0]);
    assert_eq!(store.load_canonical().unwrap().len(), 1);
    assert_eq!(store.read_events(None, 8).unwrap().events.len(), 2);
    assert_eq!(store.observation_trace_total(2).unwrap(), 2);
    assert!(store.observation_event_witness(2, 2).unwrap().is_none());
    assert_eq!(store.observation_statistics(2).unwrap().turns, 1);
}

#[test]
fn prepared_request_projects_model_and_trace_from_one_original_event() {
    let store = store();
    store.initialize(&[]).unwrap();
    let writes = count_event_writes(&store);
    event_insert::take_work();
    let (snapshot, sequence) = inspection_request(&store, 0, "finite schema");
    assert_eq!(sequence, 1);
    assert_eq!(event_insert::take_work(), (1, 0));
    assert_eq!(*writes.lock().unwrap(), (1, 0));
    let cut = store.observation_read_cut().unwrap();
    let models = store.observation_models_at(&cut, sequence, 0, 8).unwrap();
    assert_eq!(models.total, 1);
    assert_eq!(store.observation_trace_total(sequence).unwrap(), 1);
    assert_eq!(store.load_request_snapshot(&snapshot.request_id).unwrap(), snapshot);
}

#[test]
fn prepared_native_insert_failure_rolls_back_lifecycle_and_reuses_sequence() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.lock().unwrap().execute_batch("ALTER TABLE entries ADD COLUMN reject_native INTEGER CHECK(event_id!='rejected-native');").unwrap();
    let attempt = AttemptId::new("rejected-native-owner");
    let event = envelope(
        store.conversation_id(),
        "rejected-native",
        Some(attempt.clone()),
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt.clone(),
        },
    );
    assert!(matches!(
        store.append_event(event),
        Err(ConversationStoreError::Storage(_))
    ));
    let connection = store.lock().unwrap();
    let state:(u64,u64,u64)=connection.query_row("SELECT (SELECT count(*) FROM entries WHERE wire_sequence IS NOT NULL),(SELECT count(*) FROM lifecycle_state),next_event_sequence FROM rustx_store WHERE id=1",[],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(state, (0, 0, 0));
    drop(connection);
    let event = envelope(
        store.conversation_id(),
        "accepted-native",
        Some(attempt.clone()),
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt,
        },
    );
    assert_eq!(store.append_event(event).unwrap().sequence, 1);
}

#[test]
fn prepared_insert_rechecks_temp_trigger_changes_and_preserves_native_first_visibility() {
    let store = store();
    store.initialize(&[]).unwrap();
    response_start(&store, "before-trigger");
    store.lock().unwrap().execute_batch("CREATE TEMP TABLE observed_native(missing INTEGER); CREATE TEMP TRIGGER native_observer AFTER INSERT ON main.entries WHEN NEW.wire_sequence IS NOT NULL BEGIN INSERT INTO observed_native VALUES(NEW.observation_witness IS NULL); END;").unwrap();
    event_insert::take_work();
    response_start(&store, "during-trigger");
    assert_eq!(event_insert::take_work(), (0, 0));
    let connection = store.lock().unwrap();
    let missing: bool = connection
        .query_row("SELECT missing FROM observed_native", [], |row| row.get(0))
        .unwrap();
    assert!(missing);
    connection
        .execute_batch("DROP TRIGGER native_observer;")
        .unwrap();
    drop(connection);
    response_start(&store, "after-trigger");
    assert_eq!(event_insert::take_work(), (1, 0));
}

#[test]
fn pending_compaction_capture_keeps_actual_activation_and_successor_validation() {
    let store = store();
    store
        .initialize(&[user_message("prepared-projection-original", "original")])
        .unwrap();
    let receipt = store
        .commit_projection(observation_projection_input(&store, "prepared-projection"))
        .unwrap();
    assert_projection_receipt_head(&receipt);
    let expected = store
        .observation_projection_head(receipt.completed.sequence)
        .unwrap()
        .unwrap();
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    // Only the just-prepared native completion is absent. All immutable
    // activation/header authority remains in the same transaction.
    transaction
        .execute(
            "DELETE FROM entries WHERE wire_sequence=?1",
            [receipt.completed.sequence],
        )
        .unwrap();
    assert!(observation_projection::read(&transaction, receipt.completed.sequence).is_err());
    assert_eq!(
        observation_projection::pending_completion(&transaction, &receipt.completed).unwrap(),
        expected
    );
    transaction.execute("UPDATE projection_activations SET visible_journal=visible_journal+1 WHERE activation=?1", [receipt.checkpoint.activation.activation.0]).unwrap();
    assert!(observation_projection::pending_completion(&transaction, &receipt.completed).is_err());
    transaction.rollback().unwrap();
    drop(connection);
    assert_eq!(
        store
            .observation_projection_head(receipt.completed.sequence)
            .unwrap()
            .unwrap(),
        expected
    );
}

fn pending_interaction_pair(
    store: &SqliteConversationStore,
    attempt: &AttemptId,
    name: &str,
) -> [RuntimeEventEnvelope; 2] {
    use rustx_types::events::interaction::{
        AnswerSpecification, InteractionRequester, InteractionSettlement, InteractionSubject,
        QuestionSpecification, QuestionnaireSpecification,
    };
    let interaction = rustx_types::runtime::identity::InteractionId::new(name);
    let requested = rustx_types::runtime::interaction::interaction_requested_event_id(&interaction);
    let settled = rustx_types::runtime::interaction::interaction_settled_event_id(&interaction);
    let mut requested = envelope(
        store.conversation_id(),
        requested.as_str(),
        Some(attempt.clone()),
        RuntimeEvent::InteractionRequested {
            interaction_id: interaction.clone(),
            subject: InteractionSubject::Questionnaire {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: rustx_types::runtime::identity::ToolCallId::new("prepared-question-call"),
                },
                requester: InteractionRequester {
                    tool_id: rustx_types::runtime::identity::ToolId::new("prepared-question-tool"),
                    tool_name: "ask_user".into(),
                    origin: rustx_types::tools::types::ToolOrigin::Builtin,
                },
                questionnaire: QuestionnaireSpecification {
                    questions: vec![QuestionSpecification {
                        question: "Proceed with the operation?".into(),
                        header: "Confirm".into(),
                        answer: AnswerSpecification::Boolean,
                    }],
                },
            },
        },
    );
    let mut settled = envelope(
        store.conversation_id(),
        settled.as_str(),
        Some(attempt.clone()),
        RuntimeEvent::InteractionSettled {
            interaction_id: interaction,
            settlement: InteractionSettlement::QuestionnaireDeclined,
        },
    );
    requested.turn_id = Some(TurnId::new("1"));
    settled.turn_id = requested.turn_id.clone();
    [requested, settled]
}

#[test]
fn prepared_terminal_and_interaction_headers_match_stored_path_without_event_updates() {
    let prepared = store();
    let isolated = store();
    for store in [&prepared, &isolated] {
        store.initialize(&[]).unwrap();
    }
    isolated.lock().unwrap().execute_batch("CREATE TEMP TRIGGER native_header_order AFTER INSERT ON entries BEGIN SELECT NEW.wire_sequence; END;").unwrap();
    let writes = count_event_writes(&prepared);
    for store in [&prepared, &isolated] {
        let mut old_pages = Vec::new();
        for failed in [false, true] {
            let name = if failed {
                "prepared-failed"
            } else {
                "prepared-cancelled"
            };
            let attempt = response_start(store, name);
            let mut turn = envelope(
                store.conversation_id(),
                &format!("{name}-turn"),
                Some(attempt.clone()),
                RuntimeEvent::TurnStarted,
            );
            turn.turn_id = Some(TurnId::new("1"));
            store.append_event(turn).unwrap();
            for event in pending_interaction_pair(store, &attempt, name) {
                store.append_interaction_audit(event).unwrap();
                let cut = store.observation_read_cut().unwrap();
                let page = store.transcript_header_page(&cut, None, 32).unwrap();
                old_pages.push((cut, serde_json::to_vec(&page).unwrap()));
            }
            let outcome = if failed {
                RuntimeEvent::AttemptFailed {
                    attempt_id: attempt.clone(),
                    error: rustx_types::events::types::AttemptFailure::Runtime {
                        error: rustx_types::runtime::types::RuntimeError::Internal {
                            message: "original failure 水".repeat(300),
                        },
                    },
                }
            } else {
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt.clone(),
                    reason: rustx_types::runtime::types::CancellationReason::UserRequested,
                }
            };
            store
                .append_event(envelope(
                    store.conversation_id(),
                    &format!("{name}-end"),
                    Some(attempt),
                    outcome,
                ))
                .unwrap();
        }
        for (cut, bytes) in old_pages {
            assert_eq!(
                serde_json::to_vec(&store.transcript_header_page(&cut, None, 32).unwrap()).unwrap(),
                bytes
            );
        }
        let unavailable: u64 = store
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM entries WHERE observation_unavailable!=0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unavailable, 0);
    }
    assert_eq!(*writes.lock().unwrap(), (10, 0));
    assert_eq!(event_rows(&prepared), event_rows(&isolated));
    let prepared_cut = prepared.observation_read_cut().unwrap();
    let isolated_cut = isolated.observation_read_cut().unwrap();
    let page = prepared
        .transcript_header_page(&prepared_cut, None, 32)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&page).unwrap(),
        serde_json::to_vec(
            &isolated
                .transcript_header_page(&isolated_cut, None, 32)
                .unwrap()
        )
        .unwrap()
    );
    assert!(page.headers.iter().any(|header| matches!(
        header.display.as_ref().map(|display| &display.item),
        Some(crate::observation::transcript::RuntimeClientTranscriptItem::AttemptTerminal { turn }) if turn.failure.is_some()
    )));
}

#[test]
#[allow(clippy::too_many_lines)] // Real independent header failure, native history, old cut and later healthy event.
fn prepared_transcript_header_constraint_failure_preserves_native_history_and_old_cuts() {
    for interaction in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let first = response_start(&store, "before-header-fault");
        store
            .append_event(envelope(
                store.conversation_id(),
                "before-header-fault-end",
                Some(first.clone()),
                RuntimeEvent::AttemptCancelled {
                    attempt_id: first,
                    reason: rustx_types::runtime::types::CancellationReason::UserRequested,
                },
            ))
            .unwrap();
        let old_cut = store.observation_read_cut().unwrap();
        let old_page =
            serde_json::to_vec(&store.transcript_header_page(&old_cut, None, 32).unwrap()).unwrap();
        let attempt = response_start(&store, "header-fault");
        let (bad, followup) = if interaction {
            let mut turn = envelope(
                store.conversation_id(),
                "header-fault-turn",
                Some(attempt.clone()),
                RuntimeEvent::TurnStarted,
            );
            turn.turn_id = Some(TurnId::new("1"));
            store.append_event(turn).unwrap();
            let [requested, settled] =
                pending_interaction_pair(&store, &attempt, "header-fault-interaction");
            (requested, Some(settled))
        } else {
            (
                envelope(
                    store.conversation_id(),
                    "header-fault-end",
                    Some(attempt.clone()),
                    RuntimeEvent::AttemptFailed {
                        attempt_id: attempt,
                        error: rustx_types::events::types::AttemptFailure::Runtime {
                            error: rustx_types::runtime::types::RuntimeError::Internal {
                                message: "exact original failed terminal".into(),
                            },
                        },
                    },
                ),
                None,
            )
        };
        let next = store.observation_read_cut().unwrap().read.journal + 1;
        store.lock().unwrap().execute_batch(&format!("ALTER TABLE transcript_entries ADD COLUMN reject_current_header INTEGER CHECK(journal_position!={next});")).unwrap();
        let writes = count_event_writes(&store);
        event_insert::take_work();
        let (persisted, cursor) = if interaction {
            store.append_interaction_audit(bad.clone()).unwrap()
        } else {
            let persisted = store.append_event(bad.clone()).unwrap();
            let cursor = store
                .event_transcript_cursor(&bad.event_id)
                .unwrap()
                .unwrap();
            (persisted, cursor)
        };
        assert_eq!(persisted.sequence, next);
        assert_eq!(*writes.lock().unwrap(), (1, 0));
        assert_eq!(event_insert::take_work(), (1, 0));
        assert_eq!(
            store.read_events(Some(next - 1), 1).unwrap().events[0].event,
            bad.event
        );
        assert_eq!(
            store.event_transcript_cursor_at_sequence(next).unwrap(),
            Some(cursor)
        );
        assert_eq!(
            store
                .load_transcript_page(Some(TranscriptCursor::new(cursor.get() + 1)), 1)
                .unwrap()
                .entries[0]
                .cursor,
            cursor
        );
        let witness = store
            .observation_event_witness(next, next)
            .unwrap()
            .unwrap();
        assert!(witness.source_unavailable);
        assert!(store.observation_statistics(next).is_ok());
        assert_eq!(
            serde_json::to_vec(&store.transcript_header_page(&old_cut, None, 32).unwrap()).unwrap(),
            old_page
        );
        let cut = store.observation_read_cut().unwrap();
        assert!(store.transcript_header_page(&cut, None, 1).is_err());
        store
            .lock()
            .unwrap()
            .execute_batch("ALTER TABLE transcript_entries DROP COLUMN reject_current_header;")
            .unwrap();
        let healthy = if let Some(event) = followup {
            store.append_interaction_audit(event).unwrap().0
        } else {
            let attempt = response_start(&store, "after-header-fault");
            store
                .append_event(envelope(
                    store.conversation_id(),
                    "after-header-fault-end",
                    Some(attempt.clone()),
                    RuntimeEvent::AttemptCancelled {
                        attempt_id: attempt,
                        reason: rustx_types::runtime::types::CancellationReason::UserRequested,
                    },
                ))
                .unwrap()
        };
        assert!(
            !store
                .observation_event_witness(healthy.sequence, healthy.sequence)
                .unwrap()
                .unwrap()
                .source_unavailable
        );
        let cut = store.observation_read_cut().unwrap();
        assert_eq!(
            store
                .transcript_header_page(&cut, None, 1)
                .unwrap()
                .headers
                .len(),
            1
        );
        assert!(
            store
                .observation_event_witness(next, healthy.sequence)
                .unwrap()
                .unwrap()
                .source_unavailable
        );
    }
}

#[test]
fn prepared_tool_definition_keeps_own_fact_and_later_catalog_independent() {
    use crate::observation::{TraceFactKind, TraceFactQuery, TraceFactScope};
    let store = store();
    store.initialize(&[]).unwrap();
    let (request, _) = inspection_request(&store, 0, "original model definition");
    let writes = count_event_writes(&store);
    event_insert::take_work();
    let (message, event, occurrence) = inspection_assistant(&store, &request);
    assert_eq!(event_insert::take_work(), (1, 0));
    assert_eq!(*writes.lock().unwrap(), (1, 0));
    assert!(!event.observation.native_batch().unwrap().source_unavailable);
    let cut = store.observation_read_cut().unwrap();
    let original = store.observation_trace_tool_definition(&cut, &occurrence).unwrap().unwrap();
    let own = store
        .observation_trace_facts(
            &cut,
            &TraceFactQuery {
                scope: TraceFactScope::All,
                kinds: vec![TraceFactKind::AssistantMessageCommitted],
                before: None,
                after: 0,
                ascending: true,
                limit: 1,
            },
        )
        .unwrap();
    assert_eq!(own[0].sequence, event.sequence);
    assert!(
        store
            .observation_trace_tool_proposal(&cut, &occurrence)
            .is_ok()
    );
    assert_eq!(store.load_canonical().unwrap(), [message]);
    assert_eq!(
        store
            .read_events(Some(event.sequence - 1), 1)
            .unwrap()
            .events[0],
        event
    );
    let connection = store.lock().unwrap();
    let foreign_keys: u64 = connection
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(foreign_keys, 0);
    drop(connection);
    inspection_result(&store, &request);
    let (next, _) = inspection_request(&store, 1, "later original model definition");
    let (_, _, next_occurrence) = inspection_assistant(&store, &next);
    let current = store.observation_read_cut().unwrap();
    assert!(
        store
            .observation_trace_tool_definition(&current, &next_occurrence)
            .unwrap()
            .is_some()
    );
    assert_eq!(store.observation_trace_tool_definition(&cut, &occurrence).unwrap(), Some(original));
}
