use super::*;

pub fn observed_outline_matches_native(store: &Session) {
    let native = store.conversation_turns(0, 64).unwrap();
    let observed = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(observed.cut, native.cut);
    assert_eq!(observed.total, native.total as u64);
    assert_eq!(observed.turns.len(), native.turns.len());
    for (actual, original) in observed.turns.iter().zip(native.turns) {
        assert_eq!(actual.id.conversation_id, original.id.conversation_id);
        assert_eq!(actual.id.attempt_id.as_ref(), Some(&original.id.attempt_id));
        assert!(actual.id.attempt_id_source.is_none());
        assert_eq!(actual.cursor, original.cursor);
        assert_eq!(actual.prompt, original.prompt);
        assert_eq!(actual.response, original.response);
    }
}

#[test]
fn t08_t12_t14_t19_observed_turn_previews_preserve_idle_owned_and_inherited_inputs() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    adopt(&store, UserSource::Human, "Open   turn\none", None);
    start(&store, "outline-one");
    commit_text(&store, "outline-one", "outline-first", "First answer");
    observed_outline_matches_native(&store);
    adopt(&store, UserSource::Human, "Steer", Some("outline-one"));
    commit_text(&store, "outline-one", "outline-final", &"水".repeat(120));
    adopt(&store, UserSource::Human, &"🙂".repeat(50), None);
    timeout(&store, "outline-one");
    start(&store, "outline-two");
    commit_text(
        &store,
        "outline-two",
        "outline-second-final",
        "Second answer",
    );
    timeout(&store, "outline-two");
    adopt(&store, UserSource::ExternalSystem, "Notice", None);
    start(&store, "outline-three");
    timeout(&store, "outline-three");
    observed_outline_matches_native(&store);
    let page = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(page.turns[0].prompt, "Open turn one");
    assert_eq!(page.turns[0].response, format!("{}…", "水".repeat(119)));
    assert_eq!(page.turns[1].prompt, format!("{}…", "🙂".repeat(49)));
    assert_eq!(page.turns[2].prompt, "");
    let frozen = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let seed = LineageSeed::history(frozen.canonical)
        .with_turns(frozen.turns)
        .unwrap()
        .with_completed_responses(frozen.completed_responses)
        .unwrap();
    let inherited = Session::in_memory(ConversationId::generate()).unwrap();
    crate::sqlite::observation_turn::take_previews();
    inherited.initialize_lineage(&seed).unwrap();
    assert_eq!(crate::sqlite::observation_turn::take_previews(), 0);
    observed_outline_matches_native(&inherited);
    let copied = inherited.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(
        copied
            .turns
            .iter()
            .map(|turn| (&turn.prompt, &turn.response))
            .collect::<Vec<_>>(),
        page.turns
            .iter()
            .map(|turn| (&turn.prompt, &turn.response))
            .collect::<Vec<_>>()
    );
}

pub fn deny_outline_original_bodies(
    context: rusqlite::hooks::AuthContext<'_>,
) -> rusqlite::hooks::Authorization {
    use rusqlite::hooks::{AuthAction, Authorization};
    match context.action {
        AuthAction::Read {
            table_name,
            column_name,
        } if matches!(
            (table_name, column_name),
            ("entries", "event_json" | "attempt_id" | "message_json")
                | ("documents", "provenance_payload")
        ) =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

pub fn original_outline_owner(
    store: &Session,
    source: &crate::observation::turn::AttemptIdentitySource,
    through: u64,
) -> String {
    let crate::observation::turn::AttemptIdentitySource::Journal { field, .. } = source else {
        panic!("local outline must name its original Start J");
    };
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = store
            .event_value_read(field.sequence, through, &field.path, offset, 65_536)
            .unwrap();
        assert!(chunk.bytes.len() <= 65_536);
        bytes.extend(chunk.bytes);
        match chunk.next_offset {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => break,
        }
    }
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn t08_t12_t14_t19_giant_local_outline_and_window_keep_the_original_cut() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    let original = "\u{feff}owner🙂水".repeat(80_000);
    start(&store, &original);
    let opened = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(opened.total, 1);
    assert!(opened.turns[0].cursor.is_none());
    assert!(opened.turns[0].id.attempt_id.is_none());
    let source = opened.turns[0].id.attempt_id_source.as_ref().unwrap();
    assert_eq!(
        original_outline_owner(&store, source, opened.cut.journal),
        original
    );
    commit_text(
        &store,
        &original,
        "outline-giant-first",
        &"first body 水".repeat(100_000),
    );
    let before = store.observation_turns(None, Some(0), 64).unwrap();
    let at = ConversationWindowAt::TurnOrdinal {
        ordinal: 1,
        cut: before.cut.clone(),
    };
    let window = store.read_window_headers(&at, 32).unwrap();
    assert_eq!(window.target.as_ref(), Some(&before.turns[0].id));
    assert_eq!(before.turns[0].response, "");
    commit_text(
        &store,
        &original,
        "outline-giant-final",
        "Final native answer",
    );
    timeout(&store, &original);
    for index in 1..64 {
        let attempt = format!("outline-following-{index}");
        start(&store, &attempt);
        timeout(&store, &attempt);
    }
    store
        .lock()
        .unwrap()
        .authorizer(Some(deny_outline_original_bodies))
        .unwrap();
    assert_eq!(
        store
            .observation_turns(Some(&before.cut), None, 64)
            .unwrap(),
        before
    );
    let after = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!((after.total, after.turns.len()), (64, 64));
    assert_eq!(after.turns[0].response, "Final native answer");
    assert_eq!(after.turns[0].cursor, before.turns[0].cursor);
    assert_eq!(after.turns[0].id, before.turns[0].id);
    assert!(serde_json::to_vec(&after).unwrap().len() < 65_536);
    let next = store.observation_turns(None, Some(1), 1).unwrap();
    assert_eq!((next.offset, next.turns[0].ordinal), (1, 2));
    assert_eq!(
        next.turns[0].id.attempt_id.as_ref().unwrap().as_str(),
        "outline-following-1"
    );
    let old = crate::sqlite::observation_turn::selected(
        &store.lock().unwrap(),
        store.conversation_id(),
        &before.cut,
        1,
    )
    .unwrap();
    assert_eq!(old, before.turns[0]);
    store
        .lock()
        .unwrap()
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    assert_eq!(store.read_window_headers(&at, 32).unwrap(), window);
    assert!(matches!(
        store.observation_turns(None, Some(9_007_199_254_740_992), 64),
        Err(crate::StoreError::InvalidContentRange)
    ));
}

#[test]
fn t10_t14_t19_turn_header_fault_preserves_original_j_c_t_and_bootstrap() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    start(&store, "outline-fault");
    commit_text(&store, "outline-fault", "outline-fault-c", "Original body");
    let before = store.observation_turns(None, Some(0), 64).unwrap();
    store.lock().unwrap().execute_batch("CREATE TRIGGER turn_header_fault BEFORE UPDATE ON entries BEGIN SELECT RAISE(FAIL,'optional turn header'); END;").unwrap();
    let terminal = store
        .append_fixture_event(event(
            &store,
            "outline-fault",
            RuntimeEvent::AttemptTimedOut {
                attempt_id: AttemptId::new("outline-fault"),
            },
        ))
        .unwrap();
    assert!(matches!(
        terminal.event,
        RuntimeEvent::AttemptTimedOut { .. }
    ));
    assert!(terminal.sequence > before.cut.journal);
    assert_eq!(
        store.load_canonical().unwrap(),
        vec![message("outline-fault-c", "Original body")]
    );
    assert!(
        store
            .load_transcript_page(None, 64)
            .unwrap()
            .entries
            .iter()
            .any(|entry| matches!(entry.item, crate::TranscriptItem::AttemptTerminal { .. }))
    );
    observed_outline_matches_native(&store);
    assert_eq!(
        crate::sqlite::observation_turn::selected(
            &store.lock().unwrap(),
            store.conversation_id(),
            &before.cut,
            1
        )
        .unwrap(),
        before.turns[0]
    );
    let seed = LineageSeed::history(vec![message("seeded-outline", "Retained")])
        .with_turns(vec![TurnReadingProvenance {
            id: ConversationTurnId {
                conversation_id: ConversationId::generate(),
                attempt_id: AttemptId::new("inherited-outline"),
            },
            process_message_ids: vec![MessageId::new("seeded-outline")],
            preceding_message_id: None,
            prompt_message_id: None,
            outcome: InheritedTurnOutcome::TimedOut,
            started_at: None,
            ended_at: Some(Utc::now()),
            execution: None,
        }])
        .unwrap();
    let inherited = Session::in_memory(ConversationId::generate()).unwrap();
    inherited.lock().unwrap().execute_batch("CREATE TRIGGER inherited_outline_fault BEFORE UPDATE OF observation_turn_display ON documents WHEN NEW.kind='turn_provenance' BEGIN SELECT RAISE(FAIL,'optional inherited outline'); END;").unwrap();
    crate::sqlite::observation_turn::take_previews();
    inherited.initialize_lineage(&seed).unwrap();
    assert_eq!(crate::sqlite::observation_turn::take_previews(), 0);
    assert_eq!(
        inherited.load_canonical().unwrap().as_slice(),
        seed.canonical()
    );
    assert_eq!(inherited.load_inherited_turns().unwrap(), seed.turns());
    assert!(matches!(
        inherited.observation_turns(None, Some(0), 64),
        Err(crate::StoreError::Storage(_))
    ));
}

#[test]
fn turn_start_indexes_the_ordinal_once_without_an_opening_prompt() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    store.lock().unwrap().execute_batch(
        "CREATE TEMP TABLE turn_writes(ordinal INTEGER,anchor INTEGER,prompt INTEGER);
         CREATE TEMP TRIGGER count_turn_write AFTER INSERT ON turns
         BEGIN INSERT INTO turn_writes VALUES(NEW.turn_ordinal,NEW.start_seq,(SELECT prompt_ordinal FROM turn_prompts WHERE conversation_id=NEW.conversation_id AND wire_sequence=NEW.start_seq)); END;"
    ).unwrap();
    start(&store, "one-turn-write");
    let connection = store.lock().unwrap();
    let rows: Vec<(u64, u64, Option<u64>)> = connection
        .prepare("SELECT ordinal,anchor,prompt FROM turn_writes")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, [(1, 1, None)]);
    drop(connection);
    observed_outline_matches_native(&store);
    let old = store.observation_turns(None, Some(0), 64).unwrap();
    commit_text(
        &store,
        "one-turn-write",
        "one-turn-answer",
        "Answer before adoption",
    );
    assert_eq!(
        crate::sqlite::observation_turn::selected(
            &store.lock().unwrap(),
            store.conversation_id(),
            &old.cut,
            1,
        )
        .unwrap(),
        old.turns[0],
        "ordinary canonical growth preserves the earlier outline",
    );
    adopt(
        &store,
        UserSource::Human,
        "Later prompt",
        Some("one-turn-write"),
    );
    assert_eq!(
        store.observation_turns(None, Some(0), 64).unwrap().turns[0].prompt,
        "Later prompt"
    );
    assert_eq!(
        crate::sqlite::observation_turn::selected(
            &store.lock().unwrap(),
            store.conversation_id(),
            &old.cut,
            1,
        )
        .unwrap(),
        old.turns[0],
    );
}

#[test]
fn turn_outline_never_rewrites_prior_events_or_reads_a_materialized_layout() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    store.lock().unwrap().execute_batch(
        "CREATE TRIGGER immutable_entries BEFORE UPDATE ON entries BEGIN SELECT RAISE(FAIL,'immutable entry'); END;"
    ).unwrap();
    start(&store, "immutable-turn");
    commit_text(&store, "immutable-turn", "reply", "First answer");
    let earlier = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(earlier.turns[0].response, "");
    timeout(&store, "immutable-turn");
    let current = store.observation_turns(None, Some(0), 64).unwrap();
    assert_eq!(current.turns[0].response, "First answer");
    assert_eq!(
        store
            .observation_turns(Some(&earlier.cut), Some(0), 64)
            .unwrap(),
        earlier
    );
    assert_eq!(store.conversation_turns(0, 64).unwrap().turns.len(), 1);
    assert_eq!(
        store
            .observation_statistics(current.cut.journal)
            .unwrap()
            .turns,
        1
    );
    observed_outline_matches_native(&store);
}

#[test]
fn cold_outline_resolves_only_requested_messages_including_deferred_text() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cold.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let previews = crate::sqlite::observation_turn::take_previews;
    previews();
    for index in 0..3 {
        let attempt = format!("cold-{index}");
        adopt(
            &store,
            UserSource::Human,
            &format!("{index}\0{}", "水".repeat(10000)),
            None,
        );
        start(&store, &attempt);
        commit_text(
            &store,
            &attempt,
            &format!("text-{index}"),
            &"🙂".repeat(10000),
        );
        commit_text(&store, &attempt, &format!("empty-{index}"), "   ");
        timeout(&store, &attempt);
    }
    assert_eq!(previews(), 0);
    drop(store);
    let store = Session::open(id, &path).unwrap();
    let page = store.observation_turns(None, Some(1), 1).unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.turns[0].prompt, format!("1\0{}…", "水".repeat(47)));
    assert_eq!(page.turns[0].response, format!("{}…", "🙂".repeat(119)));
    assert_eq!(previews(), 2);
    store.begin_query_work();
    let full = store.observation_turns(None, Some(0), 3).unwrap();
    let work = store.finish_query_work();
    assert_eq!(full.turns[1], page.turns[0]);
    assert_eq!(previews(), 6);
    let reads: Vec<_> = work
        .iter()
        .filter(|(sql, _)| sql.contains("rustx_turn_prefix"))
        .map(|(_, work)| (work.0, work.1))
        .collect();
    assert_eq!(
        reads,
        [(1, 6), (1, 6)],
        "one header batch and one deferred batch"
    );
}

#[test]
fn outline_rejects_an_inline_body_from_another_message_at_the_same_ledger_position() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    start(&store, "source");
    commit_text(&store, "source", "first", "one");
    commit_text(&store, "source", "second", "two");
    timeout(&store, "source");
    assert_eq!(
        store.observation_turns(None, None, 1).unwrap().turns[0].response,
        "two"
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.message',
         (SELECT record->'$.message' FROM entries WHERE message_id='first'))
         WHERE message_id='second'",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.observation_turns(None, None, 1),
        Err(crate::StoreError::Storage(_))
    ));
}

#[test]
fn outline_rejects_a_display_from_another_message_at_the_same_ledger_position() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    start(&store, "source");
    commit_text(&store, "source", "first", &"one".repeat(1600));
    commit_text(&store, "source", "second", &"two".repeat(1600));
    timeout(&store, "source");
    assert!(
        store.observation_turns(None, None, 1).unwrap().turns[0]
            .response
            .starts_with("twotwo")
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET header_json=CAST(json_set(header_json,'$.display',
        (SELECT header_json->'$.display' FROM entries WHERE message_id='first')) AS BLOB)
        WHERE message_id='second'",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.observation_turns(None, None, 1),
        Err(crate::StoreError::Storage(_))
    ));
}
