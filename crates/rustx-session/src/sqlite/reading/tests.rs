use crate::LineageSeed;
use chrono::Utc;
use rusqlite::params;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, ConversationId, EventId, MessageId};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::AssistantMessageBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};

use crate::Session;
use crate::reading::*;
use crate::sqlite::seq_to_i64;
mod turn;
pub fn located(store: &Session, turn: &ConversationTurn) -> crate::TranscriptEntry {
    let cursor = turn.cursor.expect("located turn");
    let window = store
        .conversation_window(
            &ConversationWindowAt::Older {
                cut: None,
                before: rustx_transcript::durable::canonical::TranscriptCursor::new(
                    cursor.get() + 1,
                ),
            },
            1,
        )
        .unwrap();
    assert_eq!(window.page.entries[0].cursor, cursor);
    window.page.entries.into_iter().next().unwrap()
}

#[test]
fn historical_seed_cut_reads_constant_sql_work() {
    use rusqlite::StatementStatus;
    const PREVIOUS: &str = "SELECT ?1=0 OR EXISTS(SELECT 1 FROM conversation_entries WHERE position=?1),
        coalesce((SELECT wire_sequence FROM conversation_entries WHERE position<=?1 AND wire_sequence IS NOT NULL ORDER BY position DESC LIMIT 1),0),
        coalesce((SELECT message_ordinal FROM conversation_entries WHERE position<=?1 AND message_ordinal IS NOT NULL ORDER BY position DESC LIMIT 1),0),
        coalesce((SELECT position FROM conversation_entries WHERE position<=?1 AND transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0),
        coalesce((SELECT transcript_rank FROM conversation_entries WHERE position<=?1 AND transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0)";
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    connection.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001)
         INSERT INTO entries(id,wire_conversation_id,context,kind,at,record,transcript_kind,transcript_rank)
         SELECT i,?1,1,'message',0,json_object('message_ordinal',i),'message',i FROM n",
        [store.conversation_id().as_str()],
    ).unwrap();
    connection.execute("UPDATE conversations SET record=json_set(record,'$.seed',json_object('entry_start',0,'entry_end',100001,'wire',0)) WHERE rowid=1", []).unwrap();
    let mut samples = Vec::new();
    for position in [10_000, 100_000] {
        let mut steps = Vec::new();
        for sql in [PREVIOUS, super::ENTRY_CUT_SQL] {
            let mut statement = connection.prepare(sql).unwrap();
            let cut = statement
                .query_row([position], |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })
                .unwrap();
            assert_eq!(cut, (true, 0, position, position, position));
            steps.push(statement.get_status(StatementStatus::VmStep));
        }
        samples.push((steps[0], steps[1]));
    }
    eprintln!("historical seed cut query VM steps (10k, 100k), before/after: {samples:?}");
    assert_eq!(samples[0].1, samples[1].1);
    assert!(samples[1].0 >= 9 * samples[0].0);
}

#[test]
fn inherited_boundary_includes_terminal_only_turns_and_survives_local_appends() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    assert_eq!(
        store
            .load_transcript_page(None, 64)
            .unwrap()
            .inherited_through
            .get(),
        0
    );
    let seed = LineageSeed::history(vec![message("seeded", "inherited")])
        .with_turns(vec![TurnReadingProvenance {
            id: ConversationTurnId {
                conversation_id: ConversationId::generate(),
                attempt_id: AttemptId::new("empty"),
            },
            process_message_ids: Vec::new(),
            preceding_message_id: Some(MessageId::new("seeded")),
            prompt_message_id: None,
            outcome: InheritedTurnOutcome::TimedOut,
            started_at: None,
            ended_at: Some(Utc::now()),
            execution: None,
        }])
        .unwrap();
    store.initialize_lineage(&seed).unwrap();
    let seeded = store.load_transcript_page(None, 64).unwrap();
    assert_eq!(seeded.inherited_through.get(), 2);
    assert_eq!(
        seeded.entries.last().unwrap().cursor,
        seeded.inherited_through
    );
    store.initialize_lineage(&seed).unwrap();
    start(&store, "local");
    commit(&store, "local", "local-message");
    timeout(&store, "local");
    let newest = store
        .conversation_window(&ConversationWindowAt::Latest, 1)
        .unwrap();
    assert_eq!(newest.page.inherited_through, seeded.inherited_through);
    let older = store
        .conversation_window(
            &ConversationWindowAt::Older {
                cut: None,
                before: newest.page.entries[0].cursor,
            },
            64,
        )
        .unwrap();
    assert_eq!(older.page.inherited_through, seeded.inherited_through);
    store
        .commit_projection(crate::sqlite::test_support::checkpoint_commit_fixture(
            &store,
            crate::sqlite::test_support::checkpoint_fixture(
                &store,
                "inherited-boundary",
                1,
                "compacted",
            ),
            None,
        ))
        .unwrap();
    assert_eq!(
        store
            .load_transcript_page(None, 64)
            .unwrap()
            .inherited_through,
        seeded.inherited_through
    );
}

pub fn event(store: &Session, attempt: &str, kind: RuntimeEvent) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!(
            "event-{}",
            store.presentation_frontier().unwrap() + 1
        )),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: Some(AttemptId::new(attempt)),
        turn_id: None,
        timestamp: Utc::now(),
        event: kind,
    }
}
pub fn start(store: &Session, attempt: &str) {
    store
        .append_fixture_event(event(
            store,
            attempt,
            RuntimeEvent::AttemptStarted {
                attempt_id: AttemptId::new(attempt),
            },
        ))
        .unwrap();
}
pub fn message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(id),
        content: vec![AssistantContentBlock::Text(TextBlock { text: text.into() })],
    })
}
pub fn commit(store: &Session, attempt: &str, id: &str) {
    store
        .append_canonical_with_event(
            &message(id, &"界".repeat(600)),
            event(
                store,
                attempt,
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new(id),
                },
            ),
        )
        .unwrap();
}
pub fn timeout(store: &Session, attempt: &str) {
    store
        .append_fixture_event(event(
            store,
            attempt,
            RuntimeEvent::AttemptTimedOut {
                attempt_id: AttemptId::new(attempt),
            },
        ))
        .unwrap();
}
pub fn opening_message(id: &str, text: &str, source: UserSource) -> MessageBlock {
    let mut message = human(id, text);
    if let MessageBlock::User(user) = &mut message {
        user.source = source;
    }
    message
}
pub fn human(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}
pub fn commit_text(store: &Session, attempt: &str, id: &str, text: &str) {
    store
        .append_canonical_with_event(
            &message(id, text),
            event(
                store,
                attempt,
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new(id),
                },
            ),
        )
        .unwrap();
}
pub fn adopt(store: &Session, source: UserSource, text: &str, attempt: Option<&str>) {
    use crate::InboundDraft;
    let accepted = store
        .accept_inbound(InboundDraft {
            message_id: None,
            source,
            kind: InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
            timestamp: Utc::now(),
            correlation: None,
        })
        .unwrap();
    store
        .adopt_pending_batch(accepted.sequence, attempt.map(AttemptId::new))
        .unwrap();
}
#[test]
fn turn_previews_are_the_opening_human_prompt_and_the_settled_final_response() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    adopt(&store, UserSource::Human, "Open   turn\none", None);
    start(&store, "a1");
    commit_text(&store, "a1", "a1-first", "First answer");
    adopt(&store, UserSource::Human, "Steer turn one", Some("a1"));
    commit_text(&store, "a1", "a1-final", "Final answer one");
    adopt(&store, UserSource::Human, "Queued for two", None);
    let running = store.conversation_turns(0, 64).unwrap();
    assert_eq!(
        (
            running.turns[0].prompt.as_str(),
            running.turns[0].response.as_str()
        ),
        ("Open turn one", ""),
        "a turn still running at the cut has no final response",
    );
    timeout(&store, "a1");
    start(&store, "a2");
    commit_text(&store, "a2", "a2-final", "Answer two");
    timeout(&store, "a2");
    adopt(&store, UserSource::ExternalSystem, "System notice", None);
    start(&store, "a3");
    timeout(&store, "a3");
    let outline = store.conversation_turns(0, 64).unwrap();
    let previews: Vec<_> = outline
        .turns
        .iter()
        .map(|turn| (turn.prompt.as_str(), turn.response.as_str()))
        .collect();
    assert_eq!(
        previews,
        [
            ("Open turn one", "Final answer one"),
            ("Queued for two", "Answer two"),
            ("", ""),
        ]
    );
    adopt(&store, UserSource::Human, "Later", None);
    assert_eq!(
        store.conversation_turns(0, 64).unwrap().turns,
        outline.turns
    );
}
#[test]
fn delegated_tasks_open_turn_previews_without_reclassifying_the_source() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let source = UserSource::Agent {
        agent_id: rustx_identity::AgentId::new("parent"),
    };
    adopt(&store, source.clone(), "Explore the native API", None);
    start(&store, "child-first");
    commit_text(
        &store,
        "child-first",
        "child-first-answer",
        "Initial findings",
    );
    timeout(&store, "child-first");
    adopt(&store, source, "Check one more case", None);
    start(&store, "child-second");
    timeout(&store, "child-second");
    let outline = store.conversation_turns(0, 64).unwrap();
    assert_eq!(outline.turns[0].prompt, "Explore the native API");
    assert_eq!(outline.turns[1].prompt, "Check one more case");
    let window = store
        .conversation_window(
            &ConversationWindowAt::Turn {
                id: outline.turns[0].id.clone(),
                cut: outline.cut,
            },
            64,
        )
        .unwrap();
    let source = window
        .page
        .entries
        .iter()
        .find_map(|entry| match &entry.item {
            crate::TranscriptItem::Message {
                message: MessageBlock::User(user),
            } => Some(&user.source),
            _ => None,
        });
    assert!(
        matches!(source, Some(UserSource::Agent { agent_id }) if agent_id.as_str() == "parent")
    );
    let frozen = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let destination = Session::in_memory(ConversationId::generate()).unwrap();
    let seed = crate::lineage_remap::remap_seed(
        destination.conversation_id(),
        &frozen.canonical,
        &frozen.completed_responses,
        &frozen.turns,
        &frozen.raw_tool_arguments,
    )
    .unwrap();
    destination.initialize_lineage(&seed).unwrap();
    let inherited = destination.conversation_turns(0, 64).unwrap();
    assert_eq!(inherited.turns[0].prompt, "Explore the native API");
    assert_eq!(inherited.turns[1].prompt, "Check one more case");
    assert_eq!(inherited.turns[0].id, outline.turns[0].id);
    assert_eq!(inherited.turns[0].cursor.unwrap().get(), 2);
    assert!(matches!(located(&destination, &inherited.turns[0]).item,
        crate::TranscriptItem::Message { message: MessageBlock::Assistant(answer) }
        if answer.id.as_str().starts_with(destination.conversation_id().as_str())));
}

#[test]
fn distant_turn_locations_are_exact_bounded_and_read_only() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    for n in 0..600 {
        let id = format!("attempt-{n}");
        start(&store, &id);
        commit(&store, &id, &format!("m{n}"));
        timeout(&store, &id);
    }
    let before = store.conversation_read_cut().unwrap();
    let outline = store.conversation_turns(0, 64).unwrap();
    assert_eq!(outline.total, 600);
    assert_eq!(outline.turns.len(), 64);
    assert_eq!(outline.turns[0].prompt, "");
    assert_eq!(outline.turns[0].response.chars().count(), 120);
    assert!(outline.turns[0].response.ends_with('…'));
    let target = &outline.turns[0];
    let latest = store
        .conversation_window(&ConversationWindowAt::Latest, 64)
        .unwrap();
    assert!(latest.page.entries[0].cursor.get() - target.cursor.unwrap().get() > 512);
    assert!(
        matches!(&located(&store, target).item,crate::TranscriptItem::Message{message:MessageBlock::Assistant(message)} if message.id.as_str()=="m0")
    );
    let older = store
        .conversation_window(
            &ConversationWindowAt::Older {
                cut: None,
                before: latest.page.entries[0].cursor,
            },
            64,
        )
        .unwrap();
    assert_eq!(older.page.entries.len(), 64);
    assert!(older.page.entries.last().unwrap().cursor < latest.page.entries[0].cursor);
    assert_eq!(older.page.next_cursor, Some(older.page.entries[0].cursor));
    assert_eq!(
        store.conversation_read_cut().unwrap(),
        before,
        "reads neither execute nor commit any model/Tool work"
    );
    assert_eq!(store.read_request_snapshots(None, 1).unwrap().snapshots, []);
}
#[test]
fn paging_terminal_empty_and_running_attempts_keep_native_identity_order() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    start(&store, "interrupted");
    timeout(&store, "interrupted");
    start(&store, "multiple-members");
    commit(&store, "multiple-members", "first");
    commit(&store, "multiple-members", "second");
    timeout(&store, "multiple-members");
    start(&store, "running");
    let all = store.conversation_turns(0, 3).unwrap();
    assert_eq!(
        all.turns
            .iter()
            .map(|turn| turn.id.attempt_id.as_str())
            .collect::<Vec<_>>(),
        ["interrupted", "multiple-members", "running"]
    );
    assert_eq!(all.turns[0].cursor.unwrap().get(), 2);
    assert_eq!(all.turns[1].cursor.unwrap().get(), 4);
    assert!(all.turns[2].cursor.is_none());
    for (offset, expected) in all.turns.iter().enumerate() {
        assert_eq!(
            store.conversation_turns(offset, 1).unwrap().turns[0],
            *expected
        );
    }
    assert!(matches!(
        located(&store, &all.turns[0]).item,
        crate::TranscriptItem::AttemptTerminal { .. }
    ));
}
#[test]
fn copied_turns_preserve_origin_and_use_destination_locations() {
    let source = ConversationId::generate();
    let destination = Session::in_memory(ConversationId::generate()).unwrap();
    let provenance = crate::response::CompletedResponseProvenance {
        process_message_ids: vec![
            MessageId::new("copied-first"),
            MessageId::new("copied-final"),
        ],
        closing_message_id: MessageId::new("copied-final"),
        origin: crate::response::ResponseOrigin {
            conversation_id: source.clone(),
            attempt_id: AttemptId::new("origin-attempt"),
            closing_message_id: MessageId::new("source-final"),
        },
        completed_at: Utc::now(),
        retry_message_id: None,
        usage: None,
        timing: None,
        models: vec!["origin-model".into()],
    };
    destination
        .initialize_lineage(
            &LineageSeed::history(vec![
                message("unowned", "canonical text without a native owner"),
                human("copied-prompt", "  Inherited\n prompt  "),
                message("copied-first", "first"),
                message("copied-final", "final"),
            ])
            .with_turns(vec![TurnReadingProvenance {
                id: ConversationTurnId {
                    conversation_id: source.clone(),
                    attempt_id: AttemptId::new("origin-attempt"),
                },
                process_message_ids: provenance.process_message_ids.clone(),
                preceding_message_id: None,
                prompt_message_id: Some(MessageId::new("copied-prompt")),
                outcome: InheritedTurnOutcome::Completed,
                started_at: None,
                ended_at: Some(provenance.completed_at),
                execution: None,
            }])
            .unwrap()
            .with_completed_responses(vec![provenance])
            .unwrap(),
        )
        .unwrap();
    start(&destination, "new-local");
    timeout(&destination, "new-local");
    let outline = destination.conversation_turns(0, 64).unwrap();
    assert_eq!(outline.total, 2);
    assert_eq!(outline.turns[0].id.conversation_id, source);
    assert_eq!(outline.turns[0].cursor.unwrap().get(), 3);
    assert_eq!(
        (
            outline.turns[0].prompt.as_str(),
            outline.turns[0].response.as_str()
        ),
        ("Inherited prompt", "final")
    );
    assert_eq!(
        (
            outline.turns[1].prompt.as_str(),
            outline.turns[1].response.as_str()
        ),
        ("", "")
    );
    assert!(
        matches!(&located(&destination, &outline.turns[0]).item,crate::TranscriptItem::Message{message:MessageBlock::Assistant(message)} if message.id.as_str()=="copied-first")
    );
}

#[test]
fn inherited_prompt_previews_use_explicit_opening_and_response_input_owners() {
    for (input_source, eligible) in [
        (UserSource::Human, true),
        (
            UserSource::Agent {
                agent_id: rustx_identity::AgentId::new("parent"),
            },
            true,
        ),
        (UserSource::Runtime, false),
        (UserSource::ExternalSystem, false),
        (UserSource::Fleet, false),
    ] {
        for (opening, retry, expected) in [
            (None, Some("opening"), "Original question"),
            (Some("opening"), Some("steering"), "Original question"),
            (None, None, ""),
        ] {
            let source = ConversationId::generate();
            let store = Session::in_memory(ConversationId::generate()).unwrap();
            let response = crate::response::CompletedResponseProvenance {
                process_message_ids: vec![MessageId::new("first"), MessageId::new("final")],
                closing_message_id: MessageId::new("final"),
                origin: crate::response::ResponseOrigin {
                    conversation_id: source.clone(),
                    attempt_id: AttemptId::new("inherited"),
                    closing_message_id: MessageId::new("source-final"),
                },
                completed_at: Utc::now(),
                retry_message_id: retry.map(MessageId::new),
                usage: None,
                timing: None,
                models: Vec::new(),
            };
            let seed = LineageSeed::history(vec![
                opening_message("opening", "Original question", input_source.clone()),
                message("first", "first response"),
                opening_message("steering", "Later steering question", input_source.clone()),
                message("final", "final response"),
            ])
            .with_turns(vec![TurnReadingProvenance {
                id: ConversationTurnId {
                    conversation_id: source.clone(),
                    attempt_id: AttemptId::new("inherited"),
                },
                process_message_ids: response.process_message_ids.clone(),
                preceding_message_id: None,
                prompt_message_id: opening.map(MessageId::new),
                outcome: InheritedTurnOutcome::Completed,
                started_at: None,
                ended_at: Some(response.completed_at),
                execution: None,
            }])
            .unwrap()
            .with_completed_responses(vec![response])
            .unwrap();
            store.initialize_lineage(&seed).unwrap();
            let outline = store.conversation_turns(0, 64).unwrap();
            assert_eq!(
                outline.turns[0].prompt,
                if eligible { expected } else { "" }
            );
            assert_eq!(outline.turns[0].id.conversation_id, source);
            assert_eq!(outline.turns[0].cursor.unwrap().get(), 2);
            assert_eq!(outline.turns[0].response, "final response");
        }
    }
}
#[test]
fn appends_keep_turn_locations_and_reads_stay_bounded() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    start(&store, "a");
    commit(&store, "a", "a-first");
    let first = store.conversation_turns(0, 64).unwrap();
    commit(&store, "a", "a-newer");
    let later = store.conversation_turns(0, 64).unwrap();
    assert_eq!(later.turns[0].cursor, first.turns[0].cursor);
    assert!(later.cut.transcript > first.cut.transcript);
    assert_eq!(later.cut.mutation_revision, first.cut.mutation_revision);
    assert!(
        matches!(&located(&store, &later.turns[0]).item,crate::TranscriptItem::Message{message:MessageBlock::Assistant(message)} if message.id.as_str()=="a-first")
    );
    assert!(store.conversation_turns(0, 65).is_err());
    assert!(
        store
            .conversation_window(&ConversationWindowAt::Latest, 65)
            .is_err()
    );
}

#[test]
fn turn_locations_appear_once_native_work_commits() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    start(&store, "running");
    let old = store.conversation_turns(0, 64).unwrap();
    assert_eq!(old.turns[0].cursor, None);
    commit(&store, "running", "first-location");
    timeout(&store, "running");
    start(&store, "new-attempt");
    commit(&store, "new-attempt", "new-location");
    let fresh = store.conversation_turns(0, 64).unwrap();
    assert_eq!(
        fresh
            .turns
            .iter()
            .map(|turn| (turn.id.attempt_id.as_str(), turn.cursor.unwrap().get()))
            .collect::<Vec<_>>(),
        [("running", 2), ("new-attempt", 5)]
    );
    for turn in &fresh.turns {
        located(&store, turn);
    }
}

#[test]
fn pending_edits_and_removals_advance_the_mutation_epoch_without_moving_turns() {
    use crate::{InboundDraft, PendingInboundRef, PendingMutationOutcome};
    use rustx_transcript::message::types::{InboundKind, UserContentBlock, UserSource};
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    start(&store, "a");
    commit(&store, "a", "a-first");
    let accepted = store
        .accept_inbound(InboundDraft {
            message_id: None,
            source: UserSource::Human,
            kind: InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "queued".into(),
            })],
            timestamp: Utc::now(),
            correlation: None,
        })
        .unwrap();
    let first = store.conversation_turns(0, 64).unwrap();
    let anchors = [
        ConversationWindowAt::Turn {
            id: first.turns[0].id.clone(),
            cut: first.cut.clone(),
        },
        ConversationWindowAt::Older {
            before: first.turns[0].cursor.unwrap(),
            cut: Some(first.cut.clone()),
        },
    ];
    let pages = anchors
        .each_ref()
        .map(|at| store.conversation_window(at, 64).unwrap().page);
    let expected = PendingInboundRef {
        sequence: accepted.sequence,

        revision: 0,
    };
    assert!(matches!(
    store.edit_pending(&expected, "edited").unwrap(),
    PendingMutationOutcome::Applied { read_cut, .. } if read_cut.pending_total <= read_cut.pending_through
    ));
    let edited = store.conversation_turns(0, 64).unwrap();
    assert_eq!(edited.turns, first.turns);
    assert_eq!(
        (edited.cut.journal, edited.cut.transcript),
        (first.cut.journal, first.cut.transcript)
    );
    assert_eq!(edited.cut.mutation_revision, 1);
    for (at, page) in anchors.iter().zip(pages) {
        let window = store.conversation_window(at, 64).unwrap();
        assert_eq!(window.cut, first.cut);
        assert_eq!(window.page, page);
    }
    assert_eq!(
        store.edit_pending(&expected, "stale").unwrap(),
        PendingMutationOutcome::Conflict
    );
    assert_eq!(store.conversation_read_cut().unwrap(), edited.cut);
    assert!(matches!(
    store
                .remove_pending(&PendingInboundRef {
                    revision: 1,
                    ..expected
                })
                .unwrap(),
    PendingMutationOutcome::Applied { read_cut, .. } if read_cut.pending_total <= read_cut.pending_through
    ));
    let removed = store.conversation_turns(0, 64).unwrap();
    assert_eq!(removed.turns, edited.turns);
    assert_eq!(removed.cut.mutation_revision, 2);
    let latest = store
        .conversation_window(&ConversationWindowAt::Latest, 64)
        .unwrap();
    assert_eq!(
        latest.page.entries.len(),
        1,
        "a retired pending body is not read"
    );
}

#[test]
fn distant_turn_is_one_bounded_native_window_at_its_cut() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    for index in 0..2048 {
        let attempt = format!("turn-{index}");
        start(&store, &attempt);
        timeout(&store, &attempt);
    }
    let outline = store.conversation_turns(0, 64).unwrap();
    assert_eq!(outline.total, 2048);
    let first = &outline.turns[0];
    let window = store
        .conversation_window(
            &ConversationWindowAt::Turn {
                id: first.id.clone(),
                cut: outline.cut.clone(),
            },
            64,
        )
        .unwrap();
    assert_eq!(window.page.entries.len(), 64);
    assert_eq!(window.target.as_ref(), Some(&first.id));
    assert_eq!(window.target_cursor, first.cursor);
    assert_eq!(window.page.entries[0].cursor, first.cursor.unwrap());
    assert_eq!(window.cut, outline.cut);
    start(&store, "live");
    timeout(&store, "live");
    let newer = store
        .conversation_window(
            &ConversationWindowAt::Newer {
                after: window.newer_cursor.unwrap(),
                cut: window.cut.clone(),
            },
            64,
        )
        .unwrap();
    assert_eq!(newer.page.entries.len(), 64);
    assert_eq!(newer.cut, window.cut);
    assert!(
        newer
            .page
            .entries
            .iter()
            .all(|entry| entry.cursor.get() <= window.cut.transcript)
    );
    assert!(store.conversation_read_cut().unwrap().transcript > window.cut.transcript);
}

#[test]
fn distant_source_message_is_one_bounded_window_at_its_native_cursor() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let seed = LineageSeed::history(
        (0..4096)
            .map(|index| message(&format!("source-{index}"), "retained"))
            .collect(),
    );
    store.initialize_lineage(&seed).unwrap();
    let cut = store.conversation_read_cut().unwrap();
    let id = MessageId::new("source-1");
    let cursor = store.message_transcript_cursor(&id).unwrap().unwrap();
    let window = store
        .conversation_window(
            &ConversationWindowAt::Message {
                id: id.clone(),
                cut: Some(cut.clone()),
            },
            64,
        )
        .unwrap();
    assert_eq!(window.target, None);
    assert_eq!(window.target_cursor, Some(cursor));
    assert_eq!(window.page.entries.len(), 64);
    assert_eq!(window.page.entries[0].cursor, cursor);
    assert!(
        matches!(&window.page.entries[0].item, crate::TranscriptItem::Message { message } if message.id() == &id)
    );
    assert_eq!(window.cut, cut);
    assert_eq!(
        store.conversation_read_cut().unwrap(),
        cut,
        "position reads are side-effect free"
    );
    assert!(
        store
            .conversation_window(
                &ConversationWindowAt::Message {
                    id: MessageId::new("foreign"),
                    cut: None
                },
                64
            )
            .is_err()
    );
}

#[test]
fn message_windows_reject_foreign_and_future_cuts_and_survive_inbox_edits() {
    use crate::{InboundDraft, PendingInboundRef, PendingMutationOutcome};
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store
        .initialize_lineage(&LineageSeed::history(vec![message("source", "retained")]))
        .unwrap();
    let id = MessageId::new("source");
    let cut = store.conversation_read_cut().unwrap();
    let mut foreign = cut.clone();
    foreign.conversation_id = ConversationId::generate();
    assert!(
        store
            .conversation_window(
                &ConversationWindowAt::Message {
                    id: id.clone(),
                    cut: Some(foreign)
                },
                64
            )
            .is_err()
    );
    let mut future = cut.clone();
    future.transcript += 1;
    assert!(
        store
            .conversation_window(
                &ConversationWindowAt::Message {
                    id: id.clone(),
                    cut: Some(future)
                },
                64
            )
            .is_err()
    );
    start(&store, "later");
    commit_text(&store, "later", "late", "new");
    timeout(&store, "later");
    assert!(
        store
            .conversation_window(
                &ConversationWindowAt::Message {
                    id: MessageId::new("late"),
                    cut: Some(cut)
                },
                64
            )
            .is_err()
    );
    let before = store.conversation_read_cut().unwrap();
    let accepted = store
        .accept_inbound(InboundDraft {
            message_id: None,
            source: UserSource::Human,
            kind: InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "queued".into(),
            })],
            timestamp: Utc::now(),
            correlation: None,
        })
        .unwrap();
    assert!(matches!(
    store
                .edit_pending(
                    &PendingInboundRef {
                        sequence: accepted.sequence,

                        revision: 0
                    },
                    "edited"
                )
                .unwrap(),
    PendingMutationOutcome::Applied { read_cut, .. } if read_cut.pending_total <= read_cut.pending_through
    ));
    let historical = store
        .conversation_window(
            &ConversationWindowAt::Message {
                id: id.clone(),
                cut: Some(before.clone()),
            },
            64,
        )
        .unwrap();
    assert_eq!(historical.cut, before);
    let fresh = store
        .conversation_window(&ConversationWindowAt::Message { id, cut: None }, 64)
        .unwrap();
    assert_eq!(historical.page, fresh.page);
    assert_eq!(historical.target_cursor, fresh.target_cursor);
    assert_eq!(fresh.cut, store.conversation_read_cut().unwrap());
}

#[test]
fn inherited_boundary_query_work_is_independent_of_seed_size() {
    use rusqlite::StatementStatus;
    let mut measurements = Vec::new();
    let mut scanned = Vec::new();
    for size in [128, 1024, 4096] {
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        let seed = LineageSeed::history(
            (0..size)
                .map(|n| message(&format!("seed-{n}"), "inherited"))
                .collect(),
        );
        store.initialize_lineage(&seed).unwrap();
        for _ in 0..3 {
            let page = store.load_transcript_page(None, 64).unwrap();
            assert_eq!(page.entries.len(), 64);
            assert_eq!(page.inherited_through.get(), size);
            let connection = store.lock().unwrap();
            let mut query = connection
                .prepare(crate::sqlite::canonical::transcript::INHERITED_TRANSCRIPT_THROUGH_SQL)
                .unwrap();
            let boundary: i64 = query.query_row([], |row| row.get(0)).unwrap();
            assert_eq!(boundary, i64::try_from(size).unwrap());
            measurements.push(query.get_status(StatementStatus::VmStep));
            let mut aggregate = connection.prepare(
                "SELECT COALESCE(MAX(position),0) FROM (
                 SELECT t.position FROM entries m
                 JOIN entries t ON t.transcript_kind='message' AND t.message_id=m.message_id
                 WHERE m.message_ordinal <= (SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=1 AND json_type(record,'$.seed') IS NOT NULL)
                 UNION ALL SELECT position FROM visible_transcript WHERE native_reference_kind='inherited_turn')",
            ).unwrap();
            assert_eq!(
                aggregate.query_row([], |row| row.get::<_, i64>(0)).unwrap(),
                boundary
            );
            scanned.push(aggregate.get_status(StatementStatus::VmStep));
        }
    }
    assert!(measurements[0] > 0);
    assert!(
        measurements.iter().all(|steps| *steps == measurements[0]),
        "{measurements:?}"
    );
    assert!(measurements[0] < 32, "{measurements:?}");
    assert!(
        scanned[0] < scanned[3] && scanned[3] < scanned[6],
        "{scanned:?}"
    );
    eprintln!("inherited boundary VM steps: {measurements:?}; previous aggregate: {scanned:?}");
}

#[test]
fn inherited_boundary_survives_reopen_and_identical_reinitialization() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let seed = LineageSeed::history(vec![human("human", "prompt"), message("seed", "reply")]);
    {
        let store = Session::open(conversation.clone(), &path).unwrap();
        store.initialize_lineage(&seed).unwrap();
        assert_eq!(
            store
                .load_transcript_page(None, 64)
                .unwrap()
                .inherited_through
                .get(),
            2
        );
        start(&store, "local");
        commit(&store, "local", "local-message");
        timeout(&store, "local");
    }
    let reopened = Session::open(conversation, &path).unwrap();
    reopened.initialize_lineage(&seed).unwrap();
    let latest = reopened.load_transcript_page(None, 1).unwrap();
    assert_eq!(latest.entries.len(), 1);
    assert!(latest.entries[0].cursor.get() > 2);
    assert_eq!(latest.inherited_through.get(), 2);
}

#[test]
#[allow(clippy::too_many_lines)]
fn historical_opening_prompt_lookup_ignores_unrelated_future_turns() {
    use rusqlite::StatementStatus;
    let mut evidence = Vec::new();
    for mode in [
        "human",
        "agent",
        "idle",
        "previous-steering",
        "external",
        "empty",
    ] {
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        start(&store, "previous");
        if mode == "previous-steering" {
            adopt(
                &store,
                UserSource::Human,
                "Previous steering",
                Some("previous"),
            );
        }
        timeout(&store, "previous");
        let input = if mode == "agent" {
            UserSource::Agent {
                agent_id: rustx_identity::AgentId::new("parent"),
            }
        } else if mode == "external" {
            UserSource::ExternalSystem
        } else {
            UserSource::Human
        };
        if mode == "idle" {
            adopt(&store, input.clone(), "Opening", None);
        }
        start(&store, "selected");
        if matches!(mode, "human" | "agent" | "external") {
            adopt(&store, input, "Opening", Some("selected"));
        }
        timeout(&store, "selected");
        let selected_start: i64 = store.lock().unwrap().query_row(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE attempt_key='selected' AND event_kind='attempt_started' AND wire_sequence IS NOT NULL", [], |r| r.get(0)).unwrap();
        let expected = if matches!(mode, "human" | "agent" | "idle") {
            "Opening"
        } else {
            ""
        };
        let mut bounded = Vec::new();
        let mut previous = Vec::new();
        for future in 0..=512 {
            if matches!(future, 0 | 128 | 512) {
                let cut = store.conversation_read_cut().unwrap();
                assert_eq!(
                    store.conversation_turns(0, 2).unwrap().turns[1].prompt,
                    expected
                );
                let connection = store.lock().unwrap();
                let parameters = params!["selected", seq_to_i64(cut.journal).unwrap()];
                let mut query = connection
                    .prepare(crate::sqlite::reading::LOCAL_PROMPT_SQL)
                    .unwrap();
                let rows = query
                    .query_map(parameters, |r| r.get::<_, String>(0))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                assert_eq!(rows.len(), usize::from(!expected.is_empty()));
                bounded.push(query.get_status(StatementStatus::VmStep));
                let old = format!(
                    concat!(
                        "SELECT m.value FROM entries e INDEXED BY entries_journal_kind_idx,json_each(e.event_json,'$.event.message_ids') m
                    JOIN entries l ON l.message_id=m.value
                    WHERE ",
                        "e.event_kind_key",
                        "=", journal_key!(inbound_turn_adopted),
                        " AND e.wire_sequence<=?3
                    AND e.wire_sequence>(SELECT COALESCE(MAX(wire_sequence),0) FROM entries INDEXED BY entries_journal_kind_idx WHERE wire_sequence<?2 AND ",
                        "event_kind_key",
                        "=", journal_key!(attempt_started),
                        ")\n                    AND (e.attempt_id=?1 OR (e.attempt_id IS NULL AND e.wire_sequence<?2)) AND {} ORDER BY e.wire_sequence,CAST(m.key AS INTEGER)"
                    ),
                    "json_extract(l.header_json,'$.opening_prompt')=1"
                );
                let mut legacy = connection.prepare(&old).unwrap();
                let legacy_rows = legacy
                    .query_map(
                        params!["selected", selected_start, seq_to_i64(cut.journal).unwrap()],
                        |r| r.get::<_, String>(0),
                    )
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                assert_eq!(rows, legacy_rows);
                previous.push(legacy.get_status(StatementStatus::VmStep));
                let plan: Vec<String> = connection
                    .prepare(&format!(
                        "EXPLAIN QUERY PLAN {}",
                        crate::sqlite::reading::LOCAL_PROMPT_SQL
                    ))
                    .unwrap()
                    .query_map(params!["selected", seq_to_i64(cut.journal).unwrap()], |r| {
                        r.get(3)
                    })
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert!(
                    plan.iter().any(|row| row.contains(
                        "SEARCH entries USING INDEX entries_journal_observation_turn_prompt_idx"
                    )),
                    "{plan:?}"
                );
            }
            if future < 512 {
                let id = format!("future-{future}");
                start(&store, &id);
                adopt(
                    &store,
                    UserSource::Human,
                    "Unrelated future input",
                    Some(&id),
                );
                timeout(&store, &id);
            }
        }
        // With no original entries, SQLite can return before seeking the
        // adoption indexes. Once entries exist, unrelated Turns add no work.
        if mode == "empty" {
            assert!(bounded[0] <= bounded[1], "{mode}: {bounded:?}");
            assert_eq!(bounded[1], bounded[2], "{mode}: {bounded:?}");
        } else {
            assert!(
                bounded[1].abs_diff(bounded[0]) <= 1 && bounded[1] == bounded[2],
                "{mode}: {bounded:?}"
            );
        }
        assert!(previous[2] > previous[0] + 1000, "{mode}: {previous:?}");
        evidence.push((mode, bounded, previous));
    }
    eprintln!("opening prompt VM steps (bounded, prior): {evidence:?}");
}

#[test]
fn inherited_context_and_invalid_opening_owners_never_supply_a_prompt() {
    let mut context = human("context", "Context is not an opening message");
    if let MessageBlock::User(user) = &mut context {
        user.kind =
            InboundKind::Context(rustx_transcript::message::types::ContextKind::NativeEnvironment);
    }
    let history = vec![
        human("unowned", "Adjacent input has no retained owner"),
        context,
        message("answer", "Retained answer"),
    ];
    let turn = TurnReadingProvenance {
        id: ConversationTurnId {
            conversation_id: ConversationId::generate(),
            attempt_id: AttemptId::new("source"),
        },
        process_message_ids: vec![MessageId::new("answer")],
        preceding_message_id: Some(MessageId::new("unowned")),
        prompt_message_id: Some(MessageId::new("context")),
        outcome: InheritedTurnOutcome::Completed,
        started_at: None,
        ended_at: None,
        execution: None,
    };
    for invalid in ["missing", "answer"] {
        let mut invalid_turn = turn.clone();
        invalid_turn.prompt_message_id = Some(MessageId::new(invalid));
        assert!(
            LineageSeed::history(history.clone())
                .with_turns(vec![invalid_turn])
                .is_err()
        );
    }
    for opening in [Some(MessageId::new("context")), None] {
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        let mut retained = turn.clone();
        retained.prompt_message_id = opening;
        store
            .initialize_lineage(
                &LineageSeed::history(history.clone())
                    .with_turns(vec![retained])
                    .unwrap(),
            )
            .unwrap();
        let page = store.conversation_turns(0, 64).unwrap();
        assert_eq!(page.turns[0].prompt, "");
        assert_eq!(page.turns[0].response, "Retained answer");
        assert_eq!(page.turns[0].id, turn.id);
        assert_eq!(page.turns[0].cursor.unwrap().get(), 3);
        assert_eq!(
            store
                .load_transcript_page(None, 64)
                .unwrap()
                .inherited_through
                .get(),
            3
        );
    }
}

#[test]
fn tree_fork_windows_follow_the_frozen_prefix_across_nested_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    let messages: Vec<_> = (0..64).map(|i| human(&format!("m{i}"), "text")).collect();
    root.initialize(&messages).unwrap();
    let branch = |parent: &Session, keep| {
        let cut = parent
            .read_lineage_cut(parent.load_head().unwrap().revision)
            .unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, keep).unwrap();
        Session::open(id, &path).unwrap()
    };
    let child = branch(&root, 40);
    child.append_canonical(&human("new", "branch")).unwrap();
    let leaf = branch(&child, 41);
    child.append_canonical(&human("later", "excluded")).unwrap();
    leaf.append_canonical(&human("leaf", "visible")).unwrap();
    let latest = leaf
        .read_window_headers(&ConversationWindowAt::Latest, 3)
        .unwrap();
    let ids = |page: &crate::observation::TranscriptHeaderPage| {
        page.headers
            .iter()
            .map(|h| h.reference_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&latest.page), ["m39", "new", "leaf"]);
    assert_eq!(latest.cut.transcript_total, 42);
    assert_eq!(latest.cut.inherited_through, latest.page.headers[1].cursor);
    assert_eq!(latest.newer_cursor, None);
    let older = leaf
        .read_window_headers(
            &ConversationWindowAt::Older {
                before: latest.page.next_cursor.unwrap(),
                cut: Some(latest.cut.read.clone()),
            },
            2,
        )
        .unwrap();
    assert_eq!(ids(&older.page), ["m37", "m38"]);
    let newer = leaf
        .read_window_headers(
            &ConversationWindowAt::Newer {
                after: older.newer_cursor.unwrap(),
                cut: latest.cut.read.clone(),
            },
            8,
        )
        .unwrap();
    assert_eq!(newer.page, latest.page);
    let native = leaf
        .conversation_window(&ConversationWindowAt::Latest, 3)
        .unwrap();
    assert_eq!(native.page.next_cursor, latest.page.next_cursor);
    assert_eq!(native.newer_cursor, latest.newer_cursor);
    let filtered = leaf
        .conversation_window(
            &ConversationWindowAt::Newer {
                after: older.newer_cursor.unwrap(),
                cut: latest.cut.read.clone(),
            },
            8,
        )
        .unwrap();
    assert_eq!(filtered.page, native.page);
    assert_eq!(filtered.newer_cursor, native.newer_cursor);
    let mut forged = latest.cut.read;
    forged.transcript_total -= 1;
    assert!(
        leaf.read_window_headers(
            &ConversationWindowAt::Older {
                before: latest.page.next_cursor.unwrap(),
                cut: Some(forged),
            },
            2
        )
        .is_err()
    );
    let work = crate::sqlite::query_work::measure(
        &leaf.lock().unwrap(),
        "SELECT position,header_json FROM visible_transcript WHERE position<?1 ORDER BY position DESC LIMIT 3",
        [i64::MAX],
    );
    assert_eq!(work.rows, 3);
    assert_eq!(work.sorts, 0, "{work:?}");
}

#[test]
fn tree_fork_inherits_only_terminals_with_a_retained_predecessor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    start(&root, "unanchored");
    timeout(&root, "unanchored");
    for attempt in ["retained", "excluded"] {
        adopt(&root, UserSource::Human, attempt, None);
        start(&root, attempt);
        timeout(&root, attempt);
    }
    let cut = root
        .read_lineage_cut(root.load_head().unwrap().revision)
        .unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 1).unwrap();
    let fork = Session::open(id.clone(), &path).unwrap();
    turn::observed_outline_matches_native(&fork);
    let page = fork.load_transcript_page(None, 8).unwrap();
    assert_eq!(page.entries.len(), 2);
    assert!(
        matches!(&page.entries[1].item, crate::TranscriptItem::InheritedTurn { provenance }
        if provenance.id.attempt_id.as_str() == "retained")
    );
    let read = fork.observation_read_cut().unwrap();
    assert_eq!(read.transcript_total, 2);
    assert_eq!(read.inherited_through, page.entries[1].cursor);
    let headers = fork
        .read_window_headers(&ConversationWindowAt::Latest, 2)
        .unwrap();
    assert_eq!(headers.page.headers.len(), 2);
    assert_eq!(headers.page.headers[1].cursor, read.inherited_through);
    assert_eq!(headers.page.headers[1].reference_kind, "attempt_terminal");

    root.lock()
        .unwrap()
        .execute(
            "UPDATE entries SET header_journal=0 WHERE message_ordinal=2",
            [],
        )
        .unwrap();
    let checked = fork
        .read_window_headers(&ConversationWindowAt::Latest, 2)
        .unwrap();
    assert_eq!(checked.cut.transcript_total, read.transcript_total);
    assert_eq!(checked.page, headers.page);

    drop((fork, root));
    let cold = dir.path().join("cold.sqlite");
    std::fs::copy(&path, &cold).unwrap();
    let reopened = Session::open_existing(id, &cold).unwrap();
    let retained = reopened
        .read_lineage_cut(crate::working_set::SurfaceRevision::new(1))
        .unwrap();
    assert_eq!(retained.turns.len(), 1);
    assert_eq!(retained.turns[0].id.attempt_id.as_str(), "retained");
}

#[test]
fn cold_fork_rejects_malformed_parent_raw_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    root.initialize(&[message("answer", "response")]).unwrap();
    let cut = root
        .read_lineage_cut(root.load_head().unwrap().revision)
        .unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 1).unwrap();
    assert_eq!(
        root.lock()
            .unwrap()
            .execute(
                "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',42)
                 WHERE message_id='answer'",
                [],
            )
            .unwrap(),
        1
    );
    drop(root);
    let cold = dir.path().join("cold.sqlite");
    std::fs::copy(&path, &cold).unwrap();
    let reopened = Session::open_existing(id, &cold).unwrap();
    assert!(reopened.inherited_addresses().is_err());
}

#[test]
fn tree_fork_window_seeks_only_visible_descriptors() {
    use crate::sqlite::query_work;
    let mut samples = Vec::new();
    for size in [32, 320] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut leaf = Session::open(ConversationId::generate(), &path).unwrap();
        leaf.initialize(
            &(0..size)
                .map(|i| human(&format!("m{i}"), "text"))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for depth in 0..=5 {
            if depth == 0 || depth == 5 {
                let cold = Session::open_existing(leaf.conversation_id().clone(), &path).unwrap();
                let mut steps = Vec::new();
                let mut at = ConversationWindowAt::Latest;
                for offset in [0, 8] {
                    query_work::capture(&cold.lock().unwrap());
                    let read = cold.read_window_headers(&at, 8).unwrap();
                    let mut page =
                        crate::observation::transcript::transcript_header_view(read.page.clone());
                    crate::response_completed::decorate_window(
                        &cold,
                        &mut page,
                        read.cut.read.journal,
                    )
                    .unwrap();
                    let work = query_work::finish(&cold.lock().unwrap());
                    assert_eq!(read.page.headers.len(), 8);
                    assert_eq!(
                        read.page.headers[0].reference_id,
                        format!("m{}", size - offset - 8)
                    );
                    let measured: i64 = work.values().map(|work| work.total_steps).sum();
                    steps.push(measured);
                    for (sql, work) in &work {
                        if work.total_steps > 1000 {
                            eprintln!("{work:?} {sql}");
                        }
                    }
                    at = ConversationWindowAt::Older {
                        cut: Some(read.cut.read),
                        before: read.page.next_cursor.unwrap(),
                    };
                }
                let connection = cold.lock().unwrap();
                let old = query_work::measure(
                    &connection,
                    "SELECT position,header_json FROM visible_transcript WHERE position<?1 ORDER BY position DESC LIMIT 9",
                    [i64::MAX],
                );
                eprintln!("depth={depth} size={size} old={old:?} window={steps:?}");
                samples.push((old.steps, steps));
            }
            if depth < 5 {
                let cut = leaf
                    .read_lineage_cut(leaf.load_head().unwrap().revision)
                    .unwrap();
                let id = ConversationId::generate();
                Session::create_fork(&path, &id, &cut, size).unwrap();
                leaf = Session::open(id, &path).unwrap();
            }
        }
    }
    assert_eq!(samples[0].1, samples[2].1);
    assert_eq!(samples[1].1, samples[3].1);
    assert!(samples[3].0 > 2 * samples[1].0);
}

#[test]
fn cold_fork_response_window_follows_the_frozen_owner_only() {
    use crate::sqlite::test_support::append_completed_turns;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    root.initialize(&[message("unrelated", "not in the window")])
        .unwrap();
    append_completed_turns(&root, 0, 2, true);
    let cut = root
        .read_lineage_cut(root.load_head().unwrap().revision)
        .unwrap();
    let mut parent = cut.clone();
    let mut id = ConversationId::generate();
    for depth in 0..5 {
        id = ConversationId::generate();
        Session::create_fork(&path, &id, &parent, parent.canonical.len() as u64).unwrap();
        if depth < 4 {
            let leaf = Session::open(id.clone(), &path).unwrap();
            parent = leaf
                .read_lineage_cut(leaf.load_head().unwrap().revision)
                .unwrap();
        }
    }
    append_completed_turns(&root, 2, 1, false);
    root.lock().unwrap().execute(
        "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',42) WHERE message_id='unrelated'",[]
    ).unwrap();
    drop(root);
    let copy = dir.path().join("cold.sqlite");
    std::fs::copy(&path, &copy).unwrap();
    let fork = Session::open_existing(id, &copy).unwrap();
    let mut at = ConversationWindowAt::Latest;
    for expected in cut.completed_responses.iter().rev() {
        let read = fork.read_window_headers(&at, 4).unwrap();
        let mut page = crate::observation::transcript::transcript_header_view(read.page);
        crate::response_completed::decorate_window(&fork, &mut page, read.cut.read.journal)
            .unwrap();
        let responses: Vec<_> = page
            .entries
            .iter()
            .filter_map(|entry| entry.completed_response.as_ref())
            .collect();
        assert_eq!(responses.len(), 1, "{page:?}");
        let response = responses[0];
        assert_eq!(
            response.closing_message_id.as_ref(),
            Some(&expected.closing_message_id)
        );
        assert_eq!(response.retry_message_id, expected.retry_message_id);
        assert_eq!(response.origin.conversation_id, cut.conversation_id);
        assert_eq!(response.models, expected.models);
        assert_eq!(response.usage, expected.usage);
        assert_eq!(response.timing, expected.timing);
        assert_eq!(
            page.entries
                .iter()
                .filter_map(|entry| entry.turn_process.as_ref())
                .filter(|process| process.attempt_id.as_ref() == Some(&expected.origin.attempt_id))
                .count(),
            3,
            "{page:?}"
        );
        at = ConversationWindowAt::Older {
            cut: Some(read.cut.read),
            before: page.next_cursor.unwrap().into(),
        };
    }
    assert!(fork.inherited_addresses().is_err());
}

#[test]
fn tree_fork_window_skips_excluded_and_later_parent_terminals() {
    use crate::sqlite::query_work;
    for appended_later in [false, true] {
        let mut samples = Vec::new();
        for attempts in [4, 40, 160] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("store.sqlite");
            let root = Session::open(ConversationId::generate(), &path).unwrap();
            let append = |index| {
                let name = format!("turn{index}");
                adopt(&root, UserSource::Human, &name, None);
                start(&root, &name);
                timeout(&root, &name);
            };
            let initial = if appended_later { 1 } else { attempts };
            for index in 0..initial {
                append(index);
            }
            let cut = root
                .read_lineage_cut(root.load_head().unwrap().revision)
                .unwrap();
            let id = ConversationId::generate();
            Session::create_fork(&path, &id, &cut, 1).unwrap();
            for index in initial..attempts {
                append(index);
            }
            let leaf = Session::open_existing(id, &path).unwrap();
            query_work::capture(&leaf.lock().unwrap());
            let read = leaf
                .read_window_headers(&ConversationWindowAt::Latest, 2)
                .unwrap();
            let work = query_work::finish(&leaf.lock().unwrap());
            assert_eq!(read.page.headers.len(), 2);
            assert_eq!(read.page.headers[1].reference_kind, "attempt_terminal");
            assert_eq!(read.cut.transcript_total, 2);
            samples.push(work.values().map(|w| w.total_steps).sum::<i64>());
        }
        eprintln!("appended_later={appended_later} steps={samples:?}");
        assert_eq!(samples, [samples[0]; 3]);
    }
}

#[test]
fn tree_fork_window_seeks_each_visible_terminal_by_position() {
    use crate::sqlite::{canonical::transcript::window, query_work};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    let mut samples = Vec::new();
    for index in 1..=80 {
        let name = format!("turn{index:03}");
        adopt(&root, UserSource::Human, &name, None);
        start(&root, &name);
        timeout(&root, &name);
        if ![8, 80].contains(&index) {
            continue;
        }
        let cut = root
            .read_lineage_cut(root.load_head().unwrap().revision)
            .unwrap();
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, index).unwrap();
        let leaf = Session::open_existing(id, &path).unwrap();
        let cut = leaf.observation_read_cut().unwrap();
        assert_eq!(cut.transcript_total, 2 * index);
        let connection = leaf.lock().unwrap();
        query_work::capture(&connection);
        let positions = window::rows(
            &connection,
            "t.position",
            1..=i64::MAX,
            3,
            true,
            true,
            |row| row.get::<_, u64>(0),
        )
        .unwrap();
        let work = query_work::finish(&connection);
        assert_eq!(positions.len(), 3);
        assert_eq!(positions[0], cut.inherited_through.get());
        samples.push(work.values().map(|w| w.total_steps).sum::<i64>());
    }
    eprintln!("retained terminal page steps={samples:?}");
    assert_eq!(samples[0], samples[1]);
}

#[test]
fn cold_fork_response_window_rejects_foreign_identity_and_tool_occurrence() {
    use crate::sqlite::test_support::append_completed_turns;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    append_completed_turns(&root, 0, 2, true);
    let cut = root
        .read_lineage_cut(root.load_head().unwrap().revision)
        .unwrap();
    let id = ConversationId::generate();
    Session::create_fork(&path, &id, &cut, 8).unwrap();
    let parent = root.conversation_id().clone();
    drop(root);

    for (ordinal, field) in [
        (8, "id"),
        (6, "id"),
        (7, "id"),
        (7, "occurrence.assistant_message_id"),
        (7, "occurrence.block_index"),
        (7, "tool_call_id"),
        (7, "tool_id"),
    ] {
        let copy = dir.path().join(format!("{ordinal}-{field}.sqlite"));
        std::fs::copy(&path, &copy).unwrap();
        let writer = Session::open(parent.clone(), &copy).unwrap();
        let changed = writer
            .lock()
            .unwrap()
            .execute(
                "UPDATE entries SET record=json_set(record,?1,?2) WHERE message_ordinal=?3",
                params![
                    format!("$.message.{field}"),
                    cut.canonical[3].id().as_str(),
                    ordinal
                ],
            )
            .unwrap();
        assert_eq!(changed, 1);
        drop(writer);
        let fork = Session::open_existing(id.clone(), &copy).unwrap();
        let result = fork
            .read_window_headers(&ConversationWindowAt::Latest, 4)
            .and_then(|read| {
                let mut page = crate::observation::transcript::transcript_header_view(read.page);
                crate::response_completed::decorate_window(&fork, &mut page, read.cut.read.journal)
            });
        assert!(result.is_err(), "accepted corrupted {ordinal}.{field}");
    }
}

#[test]
fn fork_pages_rank_first_visible_member_across_imports_interruptions_and_nested_cuts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mixed.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    let imported = TurnReadingProvenance {
        id: ConversationTurnId {
            conversation_id: ConversationId::generate(),
            attempt_id: AttemptId::new("imported"),
        },
        process_message_ids: vec![MessageId::new("seeded")],
        preceding_message_id: None,
        prompt_message_id: None,
        outcome: InheritedTurnOutcome::Completed,
        started_at: None,
        ended_at: None,
        execution: None,
    };
    root.initialize_lineage(
        &LineageSeed::history(vec![message("seeded", "initial")])
            .with_turns(vec![imported])
            .unwrap(),
    )
    .unwrap();
    start(&root, "interrupt");
    timeout(&root, "interrupt");
    start(&root, "multi");
    commit(&root, "multi", "first");
    commit(&root, "multi", "second");
    timeout(&root, "multi");
    let fork_at = |parent: &Session, boundary: &str| {
        let id = ConversationId::generate();
        let head = parent.observation_read_cut().unwrap();
        let anchor = parent
            .read_branch_anchor(head.surface_revision, &MessageId::new(boundary), false)
            .unwrap();
        Session::commit_branch(
            &path,
            &id,
            &anchor,
            crate::sqlite::tree::BranchCommit::Fixture(None),
        )
        .unwrap();
        Session::open(id, &path).unwrap()
    };
    let fork = fork_at(&root, "second");
    start(&fork, "local");
    commit(&fork, "local", "local-answer");
    timeout(&fork, "local");
    fork.append_canonical(&human("edit", "change")).unwrap();
    let nested = fork_at(&fork, "edit");
    for (i, expected) in ["imported", "interrupt", "multi", "local"]
        .into_iter()
        .enumerate()
    {
        let page = nested.observation_turns(None, Some(i as u64), 1).unwrap();
        assert_eq!(page.total, 4);
        assert_eq!(page.turns.len(), 1);
        assert_eq!(page.turns[0].id.attempt_id, Some(AttemptId::new(expected)));
        assert_eq!(page.turns[0].ordinal, i as u64 + 1);
    }
}

#[test]
fn inherited_terminals_obey_the_retained_context_position() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("seed.sqlite");
    let root = Session::open(ConversationId::generate(), &path).unwrap();
    let mut context = human("hidden", "instructions");
    if let MessageBlock::User(user) = &mut context {
        user.kind =
            InboundKind::Context(rustx_transcript::message::types::ContextKind::NativeEnvironment);
    }
    let history = vec![
        human("start", "question"),
        context,
        message("last", "answer"),
    ];
    let terminal = |id: &str, preceding: Option<&str>| TurnReadingProvenance {
        id: ConversationTurnId {
            conversation_id: ConversationId::generate(),
            attempt_id: AttemptId::new(id),
        },
        process_message_ids: Vec::new(),
        preceding_message_id: preceding.map(MessageId::new),
        prompt_message_id: None,
        outcome: InheritedTurnOutcome::TimedOut,
        started_at: None,
        ended_at: None,
        execution: None,
    };
    let seed = LineageSeed::history(history)
        .with_turns(vec![
            terminal("leading", None),
            terminal("before-hidden", Some("start")),
            terminal("after-hidden", Some("hidden")),
        ])
        .unwrap();
    root.initialize_lineage(&seed).unwrap();
    let cut = root
        .read_lineage_cut(crate::working_set::SurfaceRevision::new(3))
        .unwrap();
    for (retained, count) in [(0, 0), (1, 2), (2, 3), (3, 4)] {
        let id = ConversationId::generate();
        Session::create_fork(&path, &id, &cut, retained).unwrap();
        let child = Session::open(id, &path).unwrap();
        let (last, total): (u64, u64) = child
            .lock()
            .unwrap()
            .query_row(
                "SELECT coalesce(max(position),0),count(*) FROM temp.fork_transcript",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(total, count, "retained {retained}");
        let head = child.observation_read_cut().unwrap();
        assert_eq!(
            (head.read.transcript, head.transcript_total),
            (last, total),
            "retained {retained}"
        );
    }
}

#[test]
fn terminal_page_after_reopen_keeps_attempt_counts_without_message_reloads() {
    for n in [0, 1, 32] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.sqlite");
        let id = ConversationId::generate();
        let store = Session::open(id.clone(), &path).unwrap();
        start(&store, "owner");
        for i in 0..n {
            commit(&store, "owner", &format!("m{i}"));
        }
        store.begin_query_work();
        timeout(&store, "owner");
        let writes = store.finish_query_work();
        drop(store);
        let store = Session::open(id, &path).unwrap();
        let cut = store.observation_read_cut().unwrap();
        store.begin_query_work();
        let page = store.transcript_header_page(&cut, None, 1).unwrap();
        let reads = store.finish_query_work();
        let calls = (
            writes.values().map(|w| w.0).sum::<usize>(),
            reads.values().map(|w| w.0).sum::<usize>(),
        );
        assert_eq!(calls, (11, 4 + usize::from(n > 0)), "assistant count {n}");
        let display = page.headers[0].display.as_ref().unwrap();
        let crate::observation::transcript::ViewTranscriptItem::AttemptTerminal { turn } =
            &display.item
        else {
            panic!()
        };
        assert_eq!(turn.message_count, n);
        assert_eq!(
            turn.control_cursor.get(),
            if n == 0 {
                page.headers[0].cursor.get()
            } else {
                2
            }
        );
    }
}
