use crate::observation::EnvelopeNativeObservation;
use crate::{CommittedModelTurn, ModelTurnSettlement, TextOutcome, TurnOutcome};

fn text_outcome(outcome: &TurnOutcome) -> &crate::CommittedModelTurnBoundary {
    let TurnOutcome::Text(boundary) = outcome else {
        panic!("text output expected")
    };
    boundary
}

fn followup(text: &str) -> crate::InboundDraft {
    crate::InboundDraft {
        kind: rustx_transcript::message::types::InboundKind::QueuedMessage,
        ..draft(text)
    }
}

struct FinalFixture {
    store: Session,
    start: PublicationStreamStart,
    message: MessageBlock,
    frames: Vec<PublicationFrame>,
}
impl FinalFixture {
    fn new() -> Self {
        Self::with_store(store())
    }
    fn with_store(store: Session) -> Self {
        store.initialize(&[]).unwrap();
        Self::with_initialized_store(store)
    }
    fn with_initialized_store(store: Session) -> Self {
        store.observe_commits();
        let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
        crate::sqlite::bounded_work_tests::freeze_native_input(&store, &mut snapshot);
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        let start = PublicationStreamStart {
            stream_id: PublicationStreamId::for_request(
                &snapshot.identity.attempt_id,
                &snapshot.provisional_message_id,
            ),
            message_id: snapshot.provisional_message_id,
            attempt_id: snapshot.identity.attempt_id,
            turn_id: snapshot.identity.turn,
            request_id: snapshot.request_id,
        };

        let message =
            MessageBlock::Assistant(rustx_transcript::message::types::AssistantMessageBlock {
                aborted: false,
                id: start.message_id.clone(),
                content: vec![
                    rustx_transcript::message::types::AssistantContentBlock::Text(
                        rustx_transcript::message::content::TextBlock {
                            text: "final 水".into(),
                        },
                    ),
                ],
            });
        let frames = vec![PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 0,
            payload: crate::stream::PublicationPayload::TextSuffix {
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
                suffix: "final 水".into(),
            },
        }];
        Self {
            store,
            start,
            message,
            frames,
        }
    }
    fn event(&self, id: &str, event: RuntimeEvent) -> RuntimeEventEnvelope {
        let mut event = envelope(
            self.store.conversation_id(),
            id,
            Some(self.start.attempt_id.clone()),
            event,
        );
        event.turn_id = (!matches!(&event.event, RuntimeEvent::AttemptCompleted { .. }))
            .then(|| self.start.turn_id.clone());
        event
    }
    fn candidate(&self) -> ModelTurnSettlement<'_> {
        let finish_reason = if matches!(&self.message, MessageBlock::Assistant(message) if message.content.iter().any(|block|matches!(block,AssistantContentBlock::ToolCall(_))))
        {
            ModelFinishReason::ToolCalls
        } else {
            ModelFinishReason::Stop
        };
        ModelTurnSettlement {
            start_tools: &[],
            batch: crate::work::BatchPolicy::default(),
            stop_hooks: None,
            start: &self.start,
            provider: self.event(
                "provider",
                RuntimeEvent::ModelRequestCompleted {
                    owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                        identity: rustx_model::snapshot::RequestIdentity {
                            attempt_id: self.start.attempt_id.clone(),
                            turn: self.start.turn_id.clone(),
                            retry_number: 0,
                        },
                    },
                    request_id: self.start.request_id.clone(),
                    finish_reason: finish_reason.clone(),
                    usage: None,
                    generation: None,
                },
            ),
            frames: &self.frames,
            assistant: &self.message,
            canonical: self.event(
                "canonical",
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: self.start.message_id.clone(),
                },
            ),
        }
    }
    fn checkpoint(&self, frames: &[PublicationFrame]) -> crate::stream::ReleasedOutput {
        let (receipts, _) = self
            .store
            .hold_publication_frames(&self.start, frames.to_vec())
            .unwrap();
        self.store.persist_held_publication(&self.start).unwrap();
        receipts
    }
    fn settle(&self) -> Result<CommittedModelTurn, StoreError> {
        self.store.settle_model_turn(self.candidate())
    }
}

fn additional_publication_start(
    store: &Session,
    attempt_id: &str,
    turn_id: &str,
) -> PublicationStreamStart {
    let mut snapshot = progress_request_snapshot(
        attempt_id,
        turn_id,
        0,
        store.load_head().unwrap().revision,
        Vec::new(),
    );
    crate::sqlite::bounded_work_tests::freeze_native_input(store, &mut snapshot);
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            &format!("{attempt_id}-start"),
            Some(snapshot.identity.attempt_id.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: snapshot.identity.attempt_id.clone(),
            },
        ))
        .unwrap();
    let mut turn = envelope(
        store.conversation_id(),
        &format!("{attempt_id}-turn"),
        Some(snapshot.identity.attempt_id.clone()),
        RuntimeEvent::TurnStarted,
    );
    turn.turn_id = Some(snapshot.identity.turn.clone());
    store.append_fixture_event(turn).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    PublicationStreamStart {
        stream_id: PublicationStreamId::for_request(
            &snapshot.identity.attempt_id,
            &snapshot.provisional_message_id,
        ),
        message_id: snapshot.provisional_message_id,
        attempt_id: snapshot.identity.attempt_id,
        turn_id: snapshot.identity.turn,
        request_id: snapshot.request_id,
    }
}

fn live_frame(start: &PublicationStreamStart, suffix: &str) -> PublicationFrame {
    PublicationFrame {
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        sequence: 0,
        payload: PublicationPayload::TextSuffix {
            block_index: ContentBlockIndex::new(0),
            suffix: suffix.into(),
        },
    }
}

#[test]
fn a_new_generation_replaces_an_abandoned_held_publication() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(
            &fixture.start,
            vec![live_frame(&fixture.start, "abandoned")],
        )
        .unwrap();

    fixture
        .store
        .append_fixture_event(envelope(
            fixture.store.conversation_id(),
            "cancel-old",
            Some(fixture.start.attempt_id.clone()),
            RuntimeEvent::AttemptTimedOut {
                attempt_id: fixture.start.attempt_id.clone(),
            },
        ))
        .unwrap();
    let next = additional_publication_start(&fixture.store, "next-generation", "1");
    assert!(
        fixture
            .store
            .hold_publication_frames(&fixture.start, vec![live_frame(&fixture.start, "late")])
            .is_err()
    );
    let (receipts, began) = fixture
        .store
        .hold_publication_frames(&next, vec![live_frame(&next, "current")])
        .expect("the next generation is not blocked by an abandoned prefix");
    assert!(began);
    assert_eq!(receipts.revision(), 1);
}

#[test]
fn unrelated_writes_neither_checkpoint_nor_consume_live_frames() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(&fixture.start, fixture.frames.clone())
        .unwrap();
    let conn = fixture.store.lock().unwrap();
    conn.execute("UPDATE conversations SET record=json_set(record,'$.mutation',1) WHERE id=rustx_conversation_row()",[]).unwrap();
    drop(conn);
    assert_eq!(
        fixture.store.load_unsettled_publication_streams().unwrap(),
        []
    );
    fixture
        .store
        .persist_held_publication(&fixture.start)
        .unwrap();
    assert_eq!(
        fixture.store.load_unsettled_publication_streams().unwrap(),
        vec![fixture.start]
    );
}

#[test]
fn live_publication_reads_do_not_wait_for_the_writer_lease() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(&fixture.start, fixture.frames.clone())
        .unwrap();
    let start = fixture.start.clone();
    let store = Arc::new(fixture.store);
    let source = rustx_observation::content::ContentSource::LivePublicationPrefix {
        component: rustx_observation::content::PublicationContentComponent::Payload,
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        attempt_id: start.attempt_id.clone(),
        turn_id: start.turn_id.clone(),
        publication_request_id: start.request_id.clone(),
        block_index: ContentBlockIndex::new(0),
    };
    let (writer_locked, writer_acquired) = std::sync::mpsc::channel();
    let (release_writer, writer_release) = std::sync::mpsc::channel();
    let writer = std::thread::spawn({
        let store = store.clone();
        move || {
            let _connection = store.lock().unwrap();
            writer_locked.send(()).unwrap();
            writer_release.recv().unwrap();
        }
    });
    writer_acquired.recv().unwrap();
    let (read_complete, read_result) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let result = store
            .live_block_header_page(&source, 1, 0, 1)
            .map(|page| page.total);
        read_complete.send(result).unwrap();
    });
    let result = read_result.recv_timeout(std::time::Duration::from_millis(250));
    release_writer.send(()).unwrap();
    writer.join().unwrap();
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            reader.join().unwrap();
            panic!("live read waited for the writer lease: {error}")
        }
    };
    reader.join().unwrap();
    assert_eq!(result.unwrap(), 1);
}

#[test]
fn staging_an_already_held_frame_commits_it_only_once() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(&fixture.start, fixture.frames.clone())
        .unwrap();

    fixture
        .store
        .persist_held_publication(&fixture.start)
        .unwrap();
    fixture
        .store
        .persist_held_publication(&fixture.start)
        .unwrap();
    let connection = fixture.store.lock().unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM output_chunks WHERE stream=?1",
                [fixture.start.stream_id.as_str()],
                |row| row.get::<_, u64>(0),
            )
            .unwrap(),
        1
    );
}

fn forbid_final_staging(fixture: &FinalFixture) {
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_final_staging BEFORE INSERT ON output_chunks BEGIN SELECT RAISE(FAIL,'final staging must not be retained'); END;",
    ).unwrap();
}

#[test]
fn final_model_settlement_reads_members_from_committed_messages() {
    let fixture = FinalFixture::new();
    let committed = fixture.settle().unwrap();
    let through = fixture.store.observation_read_cut().unwrap().read.journal;
    let counts = observation_members::members(
        &fixture.store.lock().unwrap(),
        &fixture.start.attempt_id,
        through,
    )
    .unwrap();
    assert_eq!(counts.message_count, 1);
    assert!(counts.completed_response);
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        vec![fixture.message]
    );
    assert!(committed.provider.observation.is_some());
}

#[test]
fn final_model_text_reopens_without_transient_frame_or_live_content_writes() {
    for terminal_only in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("final-text.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture =
            FinalFixture::with_store(Session::open(conversation.clone(), &path).unwrap());
        if terminal_only {
            let receipts = fixture.checkpoint(&fixture.frames);
            assert!(receipts.head(receipts.revision(), 32, 256).is_ok());
            fixture.frames[0].sequence = 1;
            fixture.frames[0].payload = PublicationPayload::TerminalOnly;
        }
        forbid_final_staging(&fixture);
        fixture.settle().unwrap();
        let expected = fixture.message.clone();
        let stream_id = fixture.start.stream_id.clone();
        drop(fixture);
        let reopened = Session::open_existing(conversation, &path).unwrap();
        assert_eq!(reopened.load_canonical().unwrap(), vec![expected]);
        let connection = reopened.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM output_chunks", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        assert!(
            super::publication::chunks::read(&connection, &stream_id)
                .unwrap()
                .is_none()
        );
    }
}

fn final_tool_frames(fixture: &mut FinalFixture) -> Vec<PublicationFrame> {
    proposal_frames(
        fixture,
        "tool-bash",
        &["{ \"z\":", " 2, \"a\":", " \"水\" }"],
    )
}

fn proposal_frames(
    fixture: &mut FinalFixture,
    tool: &str,
    parts: &[&str],
) -> Vec<PublicationFrame> {
    let call = ToolCall {
        id: ToolCallId::new("final-call"),
        tool_id: ToolId::new(tool),
        name: "bash".into(),
        arguments: serde_json::json!({"z":2,"a":"水"}),
        arguments_error: None,
    };
    let block_index = ContentBlockIndex::new(0);
    let mut payloads = vec![PublicationPayload::ProposedToolCallStarted {
        block_index,
        call: rustx_transcript::tools::types::ToolCallStart {
            id: call.id.clone(),
            tool_id: call.tool_id.clone(),
            name: call.name.clone(),
        },
    }];
    for &suffix in parts {
        payloads.push(PublicationPayload::ProposedToolCallArgumentsSuffix {
            block_index,
            call_id: call.id.clone(),
            suffix: suffix.into(),
        });
    }
    payloads.push(PublicationPayload::ProposedToolCallCompleted {
        block_index,
        call: call.clone(),
    });
    fixture.message = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: fixture.start.message_id.clone(),
        content: vec![AssistantContentBlock::ToolCall(call)],
    });
    payloads
        .into_iter()
        .enumerate()
        .map(|(sequence, payload)| PublicationFrame {
            stream_id: fixture.start.stream_id.clone(),
            message_id: fixture.start.message_id.clone(),
            sequence: sequence as u64,
            payload,
        })
        .collect()
}

#[test]
fn proposed_tool_headers_match_the_same_cut_after_reopen_without_reading_the_call_back() {
    use rustx_transcript::tools::types::CODE_MODE_TOOL_ID;
    let large = format!("{}{{ \"z\":2, \"a\": \"水\" }}", " ".repeat(96 * 1024));
    for (id, arguments) in [
        ("tool-bash", "{ \"z\": 2, \"a\": \"水\" }"),
        (CODE_MODE_TOOL_ID, "{ \"z\":2,\"a\":\"水\" }"),
        ("tool-bash", large.as_str()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proposal.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture =
            FinalFixture::with_store(Session::open(conversation.clone(), &path).unwrap());
        fixture.frames = proposal_frames(&mut fixture, id, &[arguments]);
        let starts = [crate::work::ToolStart {
            id: ToolCallId::new("final-call"),
            resume: None,
        }];
        let mut candidate = fixture.candidate();
        candidate.start_tools = &starts;
        crate::sqlite::query_work::capture(&fixture.store.lock().unwrap());
        let result = fixture.store.settle_model_turn(candidate).unwrap();
        let work = crate::sqlite::query_work::finish(&fixture.store.lock().unwrap());
        for sql in work
            .keys()
            .filter(|sql| sql.starts_with("SELECT") || sql.starts_with("WITH"))
        {
            assert!(
                !sql.contains("FROM ledger_entries")
                    && !sql.contains("FROM canonical_messages")
                    && !sql.contains("observation_tool_lifecycle_idx")
                    && !sql.contains("entries_journal_programmatic_"),
                "{sql}"
            );
        }
        let live = result.canonical_receipt.observation.unwrap();
        assert!(!live.source_unavailable);
        assert_eq!(live.head.len(), 1);
        assert_eq!(live.head[0].tool_calls.len(), 1);
        drop(fixture);
        let reader = Session::open_existing(conversation, &path).unwrap();
        let historical = reader.message_header_page(&live.read_cut, None, 8).unwrap();
        assert_eq!(live.head, historical.headers);
    }
}

#[test]
fn final_model_tool_raw_suffixes_reopen_with_or_without_a_checkpoint() {
    for prefix in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("final-tool.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture =
            FinalFixture::with_store(Session::open(conversation.clone(), &path).unwrap());
        let frames = final_tool_frames(&mut fixture);
        if prefix {
            let receipts = fixture.checkpoint(&frames[..3]);
            assert!(receipts.head(receipts.revision(), 32, 256).is_ok());
            fixture.frames = frames[3..].to_vec();
        } else {
            fixture.frames = frames;
        }
        forbid_final_staging(&fixture);
        let frontier = fixture.store.presentation_frontier().unwrap();
        fixture.store.lock().unwrap().execute_batch("CREATE TRIGGER fail_final_raw BEFORE INSERT ON entries WHEN NEW.record->'$.raw_tool_arguments'!='{}' BEGIN SELECT RAISE(FAIL,'mandatory raw retention'); END;").unwrap();
        let candidate = fixture.candidate();
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            [] as [rustx_transcript::message::types::MessageBlock; 0]
        );
        {
            let connection = fixture.store.lock().unwrap();
            assert_eq!(
                connection
                    .query_row("SELECT COUNT(*) FROM output_chunks", [], |row| row
                        .get::<_, u64>(0))
                    .unwrap(),
                u64::from(prefix)
            );
            let record =
                super::publication::chunks::read(&connection, &fixture.start.stream_id).unwrap();
            assert_eq!(record.is_some(), prefix);
            if let Some(record) = record {
                assert_eq!(record, fixture.start);
            }
            connection
                .execute_batch("DROP TRIGGER fail_final_raw;")
                .unwrap();
        }
        let candidate = fixture.candidate();
        fixture.store.settle_model_turn(candidate).unwrap();
        let message = fixture.message.clone();
        drop(fixture);
        let reopened = Session::open_existing(conversation, &path).unwrap();
        assert_eq!(reopened.load_canonical().unwrap(), vec![message.clone()]);
        let connection = reopened.lock().unwrap();
        let raw = content::canonical_raw_arguments(&connection, &[message]).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM output_chunks", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn final_model_frames_keep_sequence_and_identity_atomic() {
    for invalid in 0..3 {
        let mut fixture = FinalFixture::new();
        let frontier = fixture.store.presentation_frontier().unwrap();
        match invalid {
            0 => fixture.frames[0].sequence = 1,
            1 => fixture.frames[0].message_id = MessageId::new("foreign"),
            2 => fixture.frames[0].stream_id = PublicationStreamId::new("foreign"),
            _ => unreachable!(),
        }
        assert!(
            fixture
                .store
                .hold_publication_frames(&fixture.start, fixture.frames.clone())
                .is_err()
        );
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            [] as [rustx_transcript::message::types::MessageBlock; 0]
        );
        let connection = fixture.store.lock().unwrap();
        assert!(
            super::publication::chunks::read(&connection, &fixture.start.stream_id)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn final_model_commit_contains_ordered_facts_and_readable_canonical_output() {
    use base64::Engine as _;
    let fixture = FinalFixture::new();
    let result = fixture.settle().unwrap();
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        vec![fixture.message.clone()]
    );
    assert!(result.provider.sequence < result.canonical.sequence);
    let TurnOutcome::Text(boundary) = result.outcome else {
        panic!("expected text")
    };
    assert!(result.canonical.sequence < boundary.turn_completed.sequence);
    let TextOutcome::Complete(terminal) = boundary.next else {
        panic!("expected completion")
    };
    assert!(boundary.turn_completed.sequence < terminal.sequence);
    assert!(
        terminal.turn_id.is_none(),
        "Attempt terminal is not a Turn fact"
    );
    let source = rustx_observation::content::ContentSource::CanonicalMessageBlock {
        component: rustx_observation::content::CanonicalContentComponent::Payload,
        locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: fixture.start.message_id.clone(),
        },
        block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
    };
    let reference = fixture
        .store
        .content_descriptor(
            &source,
            rustx_observation::content::ContentRepresentation::Utf8Text,
        )
        .unwrap()
        .unwrap();
    let content = fixture.store.content_read(&reference, 0, 64).unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(content.data_base64)
            .unwrap(),
        "final 水".as_bytes()
    );
    assert_eq!(
        fixture.store.load_unsettled_publication_streams().unwrap(),
        [] as [crate::stream::PublicationStreamStart; 0]
    );
    assert!(
        fixture.settle().is_err(),
        "a committed output cannot be accepted twice"
    );
}

#[test]
fn final_model_faults_roll_back_provider_frames_canonical_and_terminal_together() {
    for stage in 0..3 {
        let fixture = FinalFixture::new();
        let frontier = fixture.store.presentation_frontier().unwrap();
        let fault = match stage {
            0 => &fixture.store.fail_publication_terminal_remaining,
            1 => &fixture.store.fail_event_remaining,
            _ => &fixture.store.fail_terminal_event_remaining,
        };
        fault.store(1, Ordering::SeqCst);
        assert!(fixture.settle().is_err());
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            [] as [rustx_transcript::message::types::MessageBlock; 0]
        );
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        let streams = fixture.store.load_unsettled_publication_streams().unwrap();
        assert!(
            streams.is_empty(),
            "first-write admission rolls back with output"
        );
        let connection = fixture.store.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM output_chunks", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        drop(connection);
        assert!(
            fixture.settle().is_ok(),
            "rollback left no provisional acceptance certificate"
        );
    }
}

fn assert_committed_settlement_reopens_and_rejects_duplicate(
    conversation: ConversationId,
    path: &std::path::Path,
    start: PublicationStreamStart,
    message: MessageBlock,
    frames: Vec<PublicationFrame>,
    watermark: Option<InboundSequence>,
) {
    let with_pending = watermark.is_some();
    let committed = Session::open(conversation, path).unwrap();
    let canonical = committed.load_canonical().unwrap();
    assert_eq!(canonical.len(), if with_pending { 2 } else { 1 });
    assert_eq!(canonical[0], message);
    let events = committed.read_events(None, 64).unwrap().events;
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, RuntimeEvent::ModelRequestCompleted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, RuntimeEvent::AssistantMessageCommitted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, RuntimeEvent::TurnCompleted))
    );
    let terminal_count = events
        .iter()
        .filter(|e| matches!(e.event, RuntimeEvent::AttemptCompleted { .. }))
        .count();
    assert_eq!(terminal_count, usize::from(!with_pending));
    if with_pending {
        assert_eq!(
            committed.load_pending().unwrap(),
            [] as [crate::PendingInboundItem; 0]
        );
    }
    {
        let connection = committed.lock().unwrap();
        assert!(
            super::publication::chunks::read(&connection, &start.stream_id)
                .unwrap()
                .is_none()
        );
    }

    let event_count_before_dup = events.len();
    let dup_fixture = FinalFixture {
        store: committed,
        start,
        message,
        frames,
    };
    let Err(dup_err) = dup_fixture.settle() else {
        panic!("duplicate settlement after reopen must fail");
    };
    assert!(
        matches!(
            dup_err,
            StoreError::PublicationViolation(_) | StoreError::TerminalViolation(_)
        ),
        "expected a closed request on duplicate settlement, got {dup_err:?}"
    );
    assert_eq!(
        dup_fixture
            .store
            .read_events(None, 64)
            .unwrap()
            .events
            .len(),
        event_count_before_dup,
        "rejected duplicate settlement must mutate nothing"
    );
}

#[test]
fn final_model_settlement_atomicity_survives_faults_reopen_and_duplicate_retry() {
    for (stage, with_pending) in [(0, false), (1, false), (2, true), (3, false)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .join(format!("settlement-stage-{stage}.sqlite"));
        let conversation = ConversationId::generate();
        let fixture = FinalFixture::with_store(Session::open(conversation.clone(), &path).unwrap());
        let watermark = if with_pending {
            fixture
                .store
                .accept_inbound(draft("steering input"))
                .unwrap();
            Some(
                fixture
                    .store
                    .select_pending_batch()
                    .unwrap()
                    .unwrap()
                    .watermark,
            )
        } else {
            None
        };
        let baseline_events = fixture.store.read_events(None, 64).unwrap().events.len();
        let fault = match stage {
            0 => &fixture.store.fail_publication_terminal_remaining,
            1 => &fixture.store.fail_event_remaining,
            2 => &fixture.store.fail_adopt_remaining,
            _ => &fixture.store.fail_terminal_event_remaining,
        };
        fault.store(1, Ordering::SeqCst);
        assert!(fixture.settle().is_err());

        let start = fixture.start.clone();
        let message = fixture.message.clone();
        let frames = fixture.frames.clone();
        let reopened = Session::open(conversation.clone(), &path).unwrap();
        assert_eq!(
            reopened.load_canonical().unwrap(),
            [] as [rustx_transcript::message::types::MessageBlock; 0],
            "stage {stage}: rolled-back fault must not leave canonical messages after reopen"
        );
        assert_eq!(
            reopened.read_events(None, 64).unwrap().events.len(),
            baseline_events,
            "stage {stage}: rolled-back fault must not leave provider/canonical/terminal events after reopen"
        );
        assert!(
            reopened
                .load_unsettled_publication_streams()
                .unwrap()
                .is_empty(),
            "stage {stage}: rolled-back fault must not leave publication streams after reopen"
        );
        if with_pending {
            assert_eq!(
                reopened.load_pending().unwrap().len(),
                1,
                "stage {stage}: failed adoption must leave pending steering intact after reopen"
            );
        }

        let retry_fixture = FinalFixture {
            store: reopened,
            start: start.clone(),
            message: message.clone(),
            frames: frames.clone(),
        };
        assert!(
            retry_fixture.settle().is_err(),
            "a reopened session cannot accept a previous process's speculative output"
        );
        drop(retry_fixture);
        fixture.settle().unwrap();
        drop(fixture);

        assert_committed_settlement_reopens_and_rejects_duplicate(
            conversation,
            &path,
            start,
            message,
            frames,
            watermark,
        );
    }
}

fn assert_adopted_items(
    store: &Session,
    mut selected: Vec<crate::PendingInboundItem>,
    adopted: &[crate::PendingInboundItem],
) {
    for item in &mut selected {
        assert!(item.transcript_cursor.is_none());
        item.transcript_cursor = Some(
            store
                .message_transcript_cursor(&item.message_id)
                .unwrap()
                .unwrap(),
        );
    }
    assert_eq!(adopted, selected);
}

#[test]
fn final_model_stages_producer_input_until_its_consuming_request() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("stage.db");
    let id = ConversationId::generate();
    let fixture = FinalFixture::with_store(Session::open(id.clone(), &path).unwrap());
    let trigger = rustx_transcript::message::types::ProducerTrigger::Actionable;
    let mut input = draft("producer message");
    input.kind = trigger.inbound_kind();
    input.source = rustx_transcript::message::types::UserSource::Runtime;
    input.correlation = Some("producer:1".into());
    let accepted = fixture.store.accept_inbound(input).unwrap();
    let committed = fixture.settle().unwrap();
    let TextOutcome::Staged(batch) = &text_outcome(&committed.outcome).next else {
        panic!("expected a staged result")
    };
    assert_eq!(batch.items[0].message_id, accepted.message_id);
    let message = fixture.message.clone();
    drop(fixture);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(reopened.load_canonical().unwrap(), [message]);
    let pending = reopened.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message_id, accepted.message_id);
    assert_eq!(pending[0].delivery.as_ref().unwrap().trigger, trigger);
}

#[test]
fn final_model_adopts_finite_pending_order_without_terminal_and_assigns_cursors() {
    let fixture = FinalFixture::new();
    let first = fixture.store.accept_inbound(draft("first")).unwrap();
    let second = fixture.store.accept_inbound(draft("second")).unwrap();
    let batch = fixture.store.select_pending_batch().unwrap().unwrap();
    let third = fixture
        .store
        .accept_inbound(followup("a separate turn"))
        .unwrap();
    let all_pending = fixture.store.load_pending().unwrap();
    let frontier = fixture.store.presentation_frontier().unwrap();
    fixture.store.arm_fail_next_adopt_commit();
    assert!(fixture.settle().is_err());
    assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
    assert_eq!(fixture.store.load_pending().unwrap(), all_pending);
    let result = fixture.settle().unwrap();
    let TurnOutcome::Text(boundary) = result.outcome else {
        panic!("expected text")
    };
    let TextOutcome::Adopted(adopted) = boundary.next else {
        panic!("expected a pending adoption")
    };
    assert!(first.transcript_cursor.is_none() && second.transcript_cursor.is_none());
    assert_adopted_items(&fixture.store, batch.items, &adopted.items);
    let remaining = fixture.store.load_pending().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].message_id, third.message_id);
    assert_eq!(remaining[0].transcript_cursor, third.transcript_cursor);
    let canonical = fixture.store.load_canonical().unwrap();
    assert_eq!(canonical.len(), 3);
    assert_eq!(canonical[0], fixture.message);
    assert_eq!(canonical[1].id(), &adopted.items[0].message_id);
    assert_eq!(canonical[2].id(), &adopted.items[1].message_id);
}

#[test]
fn final_model_leaves_explicit_queue_to_the_next_attempt() {
    for steer in [false, true] {
        let fixture = FinalFixture::new();
        let mut queued = draft("next attempt");
        queued.kind = rustx_transcript::message::types::InboundKind::QueuedMessage;
        let queued = fixture.store.accept_inbound(queued).unwrap();
        let steering = steer.then(|| fixture.store.accept_inbound(draft("steer")).unwrap());
        let committed = fixture.settle().unwrap();
        let TurnOutcome::Text(boundary) = committed.outcome else {
            panic!("expected text")
        };
        assert_eq!(matches!(boundary.next, TextOutcome::Complete(_)), !steer);
        if let Some(steering) = steering {
            let TextOutcome::Adopted(adopted) = boundary.next else {
                panic!("expected steering")
            };
            let items = adopted.items;
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].message_id, steering.message_id);
            assert!(steering.transcript_cursor.is_none());
            assert_eq!(
                items[0].transcript_cursor.unwrap(),
                fixture
                    .store
                    .message_transcript_cursor(&steering.message_id)
                    .unwrap()
                    .unwrap()
            );
        }
        let remaining = fixture.store.load_pending().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].message_id, queued.message_id);
        assert_eq!(remaining[0].transcript_cursor, queued.transcript_cursor);
        fixture
            .store
            .adopt_pending_batch(queued.sequence, None)
            .unwrap();
        let canonical = fixture.store.load_canonical().unwrap();
        assert!(matches!(canonical.last(), Some(MessageBlock::User(user))
            if user.id == queued.message_id && user.kind == rustx_transcript::message::types::InboundKind::Message));
    }
}

#[test]
fn final_model_rejects_foreign_envelopes_and_wrong_outcomes_without_partial_facts() {
    for fault in 0..4 {
        let fixture = FinalFixture::new();
        let frontier = fixture.store.presentation_frontier().unwrap();
        let mut candidate = fixture.candidate();
        match fault {
            0 => candidate.provider.turn_id = Some(TurnId::new("foreign")),
            1 => candidate.canonical.attempt_id = Some(AttemptId::new("foreign")),
            2 => {
                candidate.provider.event = RuntimeEvent::AttemptCancelled {
                    attempt_id: fixture.start.attempt_id.clone(),
                    reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
                }
            }
            _ => candidate.canonical.turn_id = Some(TurnId::new("foreign")),
        }
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            [] as [rustx_transcript::message::types::MessageBlock; 0]
        );
        assert_eq!(
            fixture.store.load_unsettled_publication_streams().unwrap(),
            [] as [crate::stream::PublicationStreamStart; 0]
        );
    }
}

fn final_family_events(result: &CommittedModelTurn) -> Vec<&RuntimeEventEnvelope> {
    let mut events = vec![&result.provider, &result.canonical];
    if let TurnOutcome::Text(boundary) = &result.outcome {
        events.push(&boundary.turn_completed);
        match &boundary.next {
            TextOutcome::Complete(terminal) => events.push(terminal),
            TextOutcome::Adopted(adopted) => events.push(adopted.adoption.as_ref().unwrap()),
            _ => {}
        }
    }
    events
}
fn assert_final_shared_family(
    result: &CommittedModelTurn,
) -> std::sync::Arc<crate::observation::NativeObservationBatch> {
    let events = final_family_events(result);
    let shared = result.provider.observation.native_arc().unwrap();
    let last = events.last().unwrap().sequence;
    assert_eq!(shared.journal_range, Some((result.provider.sequence, last)));
    assert_eq!(shared.read_cut.read.journal, last);
    assert!(!shared.source_unavailable);
    let crate::observation::NativeObservationTransition::ModelTurnSettlement { assistant, .. } =
        &shared.transition
    else {
        panic!("every member must reference the final settlement");
    };
    assert!(Arc::ptr_eq(
        assistant,
        result.canonical_receipt.observation.as_ref().unwrap()
    ));
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.sequence, result.provider.sequence + index as u64);
        assert!(Arc::ptr_eq(
            &shared,
            &event.observation.native_arc().unwrap()
        ));
    }
    shared
}

#[test]
fn final_model_shared_family_retains_terminal_and_tool_boundaries() {
    use crate::observation::{ModelTurnObservationBoundary, NativeObservationTransition};
    for tools in [false, true] {
        let mut fixture = FinalFixture::new();
        if tools {
            fixture.frames = final_tool_frames(&mut fixture);
        }
        let before = fixture.store.presentation_frontier().unwrap();
        let candidate = fixture.candidate();
        crate::sqlite::query_work::capture(&fixture.store.lock().unwrap());
        let result = fixture.store.settle_model_turn(candidate).unwrap();
        let statements = crate::sqlite::query_work::finish(&fixture.store.lock().unwrap());
        assert!(!statements.contains_key(crate::sqlite::reading::CUT_SQL));
        let writes = statements
            .iter()
            .filter(|(sql, _)| sql.starts_with("UPDATE conversations SET"))
            .map(|(_, work)| work.calls)
            .sum::<usize>();
        assert_eq!(writes, 1, "one foreground transition per settlement");
        let turn_reads = statements
            .iter()
            .filter(|(sql, _)| sql.starts_with("SELECT") && sql.contains("observation_turn_anchor"))
            .map(|(_, work)| work.calls)
            .sum::<usize>();
        assert_eq!(turn_reads, 0, "settlement must not hydrate turn outlines");
        assert!(
            !statements
                .keys()
                .any(|sql| sql.contains("entries_journal_observation_unavailable_idx"))
        );
        if let TurnOutcome::Tools { intents, .. } = &result.outcome {
            let intent = intents.last().unwrap();
            assert_eq!(
                intent.observation.native_batch().unwrap().read_cut,
                fixture.store.observation_read_cut().unwrap()
            );
        }
        let shared = assert_final_shared_family(&result);
        let NativeObservationTransition::ModelTurnSettlement {
            provider,
            canonical,
            assistant,
            boundary,
        } = &shared.transition
        else {
            panic!("one native output must retain its closed model family");
        };
        assert_eq!(provider.sequence, result.provider.sequence);
        assert_eq!(provider.event_kind, "model_request_completed");
        assert_eq!(canonical.sequence, result.canonical.sequence);
        assert_eq!(canonical.event_kind, "assistant_message_committed");
        assert!(Arc::ptr_eq(
            assistant,
            result.canonical_receipt.observation.as_ref().unwrap()
        ));
        assert_eq!(assistant.count, 1);
        assert_eq!(assistant.read_cut, shared.read_cut);
        assert!(
            assistant
                .head
                .iter()
                .any(|header| header.identity.as_ref() == Some(&fixture.start.message_id))
        );
        if tools {
            assert!(boundary.is_none());
            assert_eq!(fixture.store.presentation_frontier().unwrap(), before + 3);
            assert!(shared.pending.is_none());
        } else {
            let Some(ModelTurnObservationBoundary::Completed { turn, attempt }) = boundary else {
                panic!("ordinary final answer must close its turn and attempt");
            };
            assert_eq!(turn.event_kind, "turn_completed");
            assert_eq!(attempt.event_kind, "attempt_completed");
            assert_eq!(fixture.store.presentation_frontier().unwrap(), before + 4);
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn final_model_adoption_family_keeps_assistant_when_more_than_eight_users_replace_head() {
    use crate::observation::{ModelTurnObservationBoundary, NativeObservationTransition};
    let fixture = FinalFixture::new();
    for index in 0..12 {
        fixture
            .store
            .accept_inbound(draft(&format!("selected-{index}")))
            .unwrap();
    }
    let selected = fixture.store.select_pending_batch().unwrap().unwrap();
    assert_eq!(selected.items.len(), 12);
    let remaining = fixture
        .store
        .accept_inbound(followup("not selected"))
        .unwrap();
    let result = fixture.settle().unwrap();
    let shared = assert_final_shared_family(&result);
    let NativeObservationTransition::ModelTurnSettlement {
        assistant,
        boundary:
            Some(ModelTurnObservationBoundary::Adopted {
                turn,
                adoption,
                canonical,
            }),
        ..
    } = &shared.transition
    else {
        panic!("selected pending input owns the adopted boundary");
    };
    assert_eq!(turn.event_kind, "turn_completed");
    assert_eq!(adoption.event_kind, "inbound_turn_adopted");
    assert!(
        assistant
            .head
            .iter()
            .any(|header| header.identity.as_ref() == Some(&fixture.start.message_id))
    );
    assert_eq!(canonical.head.len(), 8);
    assert!(
        canonical
            .head
            .iter()
            .all(|header| header.identity.as_ref() != Some(&fixture.start.message_id))
    );
    assert_eq!(canonical.count, 12);
    let TextOutcome::Adopted(committed) = &text_outcome(&result.outcome).next else {
        panic!("expected adoption")
    };
    assert_adopted_items(&fixture.store, selected.items, &committed.items);
    assert!(
        committed
            .canonical_receipts
            .iter()
            .all(|receipt| Arc::ptr_eq(canonical, receipt.observation.as_ref().unwrap()))
    );
    assert!(Arc::ptr_eq(shared.canonical.as_ref().unwrap(), canonical));
    assert_eq!(canonical.read_cut, shared.read_cut);
    assert_eq!(assistant.read_cut.ledger_through, assistant.last_position);
    assert_eq!(assistant.last_position + 1, canonical.first_position);
    assert_eq!(
        (
            assistant.first_position,
            canonical.last_position,
            assistant.count + canonical.count
        ),
        (1, 13, 13)
    );
    let pending = shared.pending.as_ref().unwrap();
    assert!(Arc::ptr_eq(
        pending,
        committed.pending_observation.as_ref().unwrap()
    ));
    assert_eq!(
        pending.native_release_sequence,
        shared.journal_range.map(|(_, last)| last)
    );
    assert_eq!(pending.total, 1);
    assert_eq!(pending.head[0].sequence, remaining.sequence.get());
    assert_eq!(fixture.store.load_canonical().unwrap().len(), 13);
    assert!(
        fixture
            .store
            .message_transcript_cursor(&remaining.message_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn final_model_settlement_publishes_a_complete_receipt_without_followup_updates() {
    for member in 1..=4 {
        for bytes in ["NULL", "x'7b'"] {
            let fixture = FinalFixture::new();
            let before = fixture.store.presentation_frontier().unwrap();
            let sequence = before + member;
            fixture.store.lock().unwrap().execute_batch(&format!(
                "CREATE TRIGGER damage_final_witness AFTER UPDATE OF observation_witness ON entries WHEN NEW.wire_sequence={sequence} AND NEW.observation_witness IS NOT NULL BEGIN UPDATE entries SET observation_witness={bytes} WHERE wire_sequence=NEW.wire_sequence; END;"
            )).unwrap();
            let result = fixture.settle().unwrap();
            let TextOutcome::Complete(terminal) = &text_outcome(&result.outcome).next else {
                panic!("expected completion")
            };
            let last = terminal.sequence;
            assert!(
                final_family_events(&result)
                    .iter()
                    .all(|event| event.observation.is_some()),
                "member {member} has no receipt"
            );
            let shared = result.provider.observation.native_arc().unwrap();
            assert_eq!(shared.journal_range, Some((result.provider.sequence, last)));
            assert!(
                final_family_events(&result)
                    .iter()
                    .all(|event| Arc::ptr_eq(&shared, &event.observation.native_arc().unwrap()))
            );
            assert_eq!(
                fixture.store.load_canonical().unwrap(),
                vec![fixture.message.clone()]
            );
            assert_eq!(fixture.store.presentation_frontier().unwrap(), before + 4);
        }
    }
}

#[test]
fn final_model_missing_pending_receipt_marks_the_entire_adoption_family_unavailable() {
    let fixture = FinalFixture::new();
    fixture.store.accept_inbound(draft("selected")).unwrap();
    fixture
        .store
        .accept_inbound(followup("retained pending"))
        .unwrap();
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER damage_final_pending AFTER INSERT ON entries WHEN json_extract(NEW.event_json,'$.event.type')='inbound_turn_adopted' BEGIN UPDATE submissions SET record=json_object('id','damaged') WHERE channel='inbound' AND status='queued'; END;"
    ).unwrap();
    let result = fixture.settle().unwrap();
    let shared = result.provider.observation.native_arc().unwrap();
    assert!(shared.source_unavailable);
    assert!(shared.pending.is_none());
    assert!(
        final_family_events(&result)
            .iter()
            .all(|event| Arc::ptr_eq(&shared, &event.observation.native_arc().unwrap()))
    );
    let TextOutcome::Adopted(adopted) = &text_outcome(&result.outcome).next else {
        panic!("expected adoption")
    };
    assert!(adopted.pending_observation.is_none());
    let last = final_family_events(&result).last().unwrap().sequence;
    assert_eq!(shared.journal_range, Some((result.provider.sequence, last)));
    assert_eq!(shared.read_cut.read.journal, last);
    assert!(fixture.store.load_pending().is_err());
    assert_eq!(fixture.store.load_canonical().unwrap().len(), 2);
}

#[test]
fn final_model_settlement_never_reads_configuration_with_or_without_live_prefix() {
    for live_prefix in [false, true] {
        let mut fixture = FinalFixture::new();
        if live_prefix {
            fixture.checkpoint(&fixture.frames);
            fixture.frames[0].sequence = 1;
            fixture.frames[0].payload = PublicationPayload::TerminalOnly;
        }
        configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
        configuration::CONFIGURATION_READ_WORK.with(|work| work.set((0, 0)));
        configuration::CONFIGURATION_BYTE_PROBES.with(|work| work.set(0));
        fixture.settle().unwrap();
        assert_eq!(
            configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            0
        );
        assert_eq!(
            configuration::CONFIGURATION_READ_WORK.with(std::cell::Cell::get),
            (0, 0)
        );
        assert_eq!(
            configuration::CONFIGURATION_BYTE_PROBES.with(std::cell::Cell::get),
            0
        );
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            vec![fixture.message.clone()]
        );
    }
}

#[test]
fn prepared_final_settlement_writes_each_event_once_with_final_raw_trace_bindings() {
    for tool in [false, true] {
        let mut fixture = FinalFixture::new();
        if tool {
            fixture.frames = final_tool_frames(&mut fixture);
        }
        let writes = super::event_insert_tests::count_event_writes(&fixture.store);
        event_insert::take_work();
        let candidate = fixture.candidate();
        let result = fixture.store.settle_model_turn(candidate).unwrap();
        let events = if tool { 3 } else { 4 };
        assert_eq!(*writes.lock().unwrap(), (events, 0));
        assert_eq!(event_insert::take_work(), events);
        let connection = fixture.store.lock().unwrap();
        let trace = observation_trace::header(
            &connection,
            result.canonical.sequence,
            result.canonical.sequence,
        )
        .unwrap();
        assert_eq!(trace.canonical_fields_ready, Some(true));
        if tool {
            let raw = content::canonical_raw_arguments(
                &connection,
                std::slice::from_ref(&fixture.message),
            )
            .unwrap();
            assert_eq!(raw.len(), 1);
            assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
        }
    }
}

#[test]
fn prepared_final_raw_constraint_failure_preserves_native_error_priority_and_rolls_back() {
    let mut fixture = FinalFixture::new();
    fixture.frames = final_tool_frames(&mut fixture);
    fixture
        .store
        .lock()
        .unwrap()
        .execute_batch(
            "ALTER TABLE entries ADD COLUMN reject_raw INTEGER CHECK(record->'$.raw_tool_arguments'='{}');",
        )
        .unwrap();
    let before = fixture.store.presentation_frontier().unwrap();
    let mut candidate = fixture.candidate();
    candidate.canonical.event_id = fixture.store.read_events(None, 1).unwrap().events[0]
        .event_id
        .clone();
    let error = fixture
        .store
        .settle_model_turn(candidate)
        .err()
        .expect("native duplicate rejected");
    assert!(
        error.to_string().contains("insert runtime event"),
        "native duplicate precedes the independent raw retention failure: {error}"
    );
    assert_eq!(fixture.store.presentation_frontier().unwrap(), before);
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
    let candidate = fixture.candidate();
    assert!(fixture.store.settle_model_turn(candidate).is_err());
    assert_eq!(fixture.store.presentation_frontier().unwrap(), before);
    let connection = fixture.store.lock().unwrap();
    let leaked: (u64,u64,u64) = connection.query_row("SELECT (SELECT count(*) FROM output_chunks),(SELECT COUNT(message_ordinal) FROM entries WHERE record->'$.raw_tool_arguments'!='{}'),(SELECT count(*) FROM entries WHERE wire_sequence>3)", [], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(leaked, (0, 0, 0));
    connection
        .execute_batch("ALTER TABLE entries DROP COLUMN reject_raw;")
        .unwrap();
    drop(connection);
    let candidate = fixture.candidate();
    fixture.store.settle_model_turn(candidate).unwrap();
}

#[test]
fn prepared_final_derived_constraint_retry_retains_original_raw_exactly_once() {
    let mut fixture = FinalFixture::new();
    fixture.frames = final_tool_frames(&mut fixture);
    fixture.store.lock().unwrap().execute_batch("ALTER TABLE entries ADD COLUMN reject_assistant_coordinate INTEGER CHECK(observation_turn_anchor IS NULL);").unwrap();
    event_insert::take_work();
    let candidate = fixture.candidate();
    let before = fixture.store.presentation_frontier().unwrap();
    assert!(fixture.store.settle_model_turn(candidate).is_err());
    assert_eq!(fixture.store.presentation_frontier().unwrap(), before);
    fixture
        .store
        .lock()
        .unwrap()
        .execute_batch("ALTER TABLE entries DROP COLUMN reject_assistant_coordinate;")
        .unwrap();
    event_insert::take_work();
    let candidate = fixture.candidate();
    let result = fixture.store.settle_model_turn(candidate).unwrap();
    assert_eq!(event_insert::take_work(), 3);
    let connection = fixture.store.lock().unwrap();
    let raw = content::canonical_raw_arguments(&connection, std::slice::from_ref(&fixture.message))
        .unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
    assert!(
        !result
            .canonical
            .observation
            .native_batch()
            .unwrap()
            .source_unavailable
    );
    assert_eq!(
        observation_trace::header(
            &connection,
            result.canonical.sequence,
            result.canonical.sequence
        )
        .unwrap()
        .canonical_fields_ready,
        Some(true)
    );
}

fn publication_display_rows(store: &Session) -> Vec<Vec<rusqlite::types::Value>> {
    let connection = store.lock().unwrap();
    let mut statement = connection.prepare("SELECT header_json,message_ordinal,CASE WHEN transcript_kind='message' THEN position END,header_journal FROM entries WHERE message_ordinal IS NOT NULL ORDER BY message_ordinal").unwrap();
    statement
        .query_map([], |row| (0..4).map(|column| row.get(column)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
#[allow(clippy::too_many_lines)]
fn publication_header_reuses_one_body_capture() {
    for kind in ["text", "large_text", "tool", "unretained_tool"] {
        let mut fixture = FinalFixture::new();
        let tool = kind.ends_with("tool");
        if tool {
            fixture.frames = final_tool_frames(&mut fixture);
            if kind == "unretained_tool" {
                let name = "n".repeat(140_000);
                let MessageBlock::Assistant(message) = &mut fixture.message else {
                    unreachable!()
                };
                let AssistantContentBlock::ToolCall(call) = &mut message.content[0] else {
                    unreachable!()
                };
                call.name.clone_from(&name);
                for frame in &mut fixture.frames {
                    match &mut frame.payload {
                        PublicationPayload::ProposedToolCallStarted { call, .. } => {
                            call.name.clone_from(&name);
                        }
                        PublicationPayload::ProposedToolCallCompleted { call, .. } => {
                            call.name.clone_from(&name);
                        }
                        _ => {}
                    }
                }
            }
        } else if kind == "large_text" {
            let text = "exact text 水".repeat(500);
            let MessageBlock::Assistant(message) = &mut fixture.message else {
                unreachable!()
            };
            message.content = vec![AssistantContentBlock::Text(
                rustx_transcript::message::content::TextBlock { text: text.clone() },
            )];
            fixture.frames[0].payload = PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: text,
            };
        }
        let before = fixture.store.observation_read_cut().unwrap();
        observation::index::take_publication_captures();
        let candidate = fixture.candidate();
        let committed = fixture.store.settle_model_turn(candidate).unwrap();
        assert!(
            !committed
                .canonical
                .observation
                .native_batch()
                .unwrap()
                .source_unavailable,
            "{kind}"
        );
        assert_eq!(observation::index::take_publication_captures(), 1, "{kind}");
        let actual = publication_display_rows(&fixture.store);
        {
            let connection = fixture.store.lock().unwrap();
            observation::index::index_message(&connection, &fixture.message, Some(1)).unwrap();
        }
        assert_eq!(publication_display_rows(&fixture.store), actual, "{kind}");
        assert_eq!(
            fixture
                .store
                .transcript_header_page(&before, None, 32)
                .unwrap()
                .headers,
            [] as [crate::observation::TranscriptHeader; 0]
        );
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            vec![fixture.message.clone()]
        );
    }
}

#[test]
fn publication_header_and_transcript_cursor_arrive_on_the_same_insert() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .lock()
        .unwrap()
        .execute_batch(
            "
        CREATE TRIGGER complete_header BEFORE INSERT ON entries WHEN NEW.message_ordinal IS NOT NULL AND
            json_extract(NEW.header_json,'$.transcript_cursor') IS NOT NEW.id
            BEGIN SELECT RAISE(ABORT,'incomplete message insert'); END;
        CREATE TRIGGER no_patch BEFORE UPDATE OF header_json ON entries
            BEGIN SELECT RAISE(ABORT,'redundant message update'); END;
    ",
        )
        .unwrap();
    observation::index::take_publication_captures();
    let committed = fixture.settle().unwrap();
    assert_eq!(observation::index::take_publication_captures(), 1);
    let connection = fixture.store.lock().unwrap();
    let header = observation::message(&connection, fixture.message.id())
        .unwrap()
        .unwrap();
    assert!(header.transcript_cursor.is_some());
    assert!(
        !committed
            .canonical
            .observation
            .native_batch()
            .unwrap()
            .source_unavailable
    );
}

#[test]
fn bounded_work_staged_publication_and_final_settlement_sql() {
    use crate::sqlite::query_work::{self, HISTORY_SIZES};
    for tools in [false, true] {
        let mut samples = Vec::new();
        for size in HISTORY_SIZES.map(|size| size * 2) {
            let store = crate::sqlite::bounded_work_tests::history(size);
            let mut fixture = FinalFixture::with_initialized_store(store);
            let frames = if tools {
                final_tool_frames(&mut fixture)
            } else {
                ["final ", "水"]
                    .into_iter()
                    .enumerate()
                    .map(|(sequence, suffix)| PublicationFrame {
                        stream_id: fixture.start.stream_id.clone(),
                        message_id: fixture.start.message_id.clone(),
                        sequence: sequence as u64,
                        payload: PublicationPayload::TextSuffix {
                            block_index: ContentBlockIndex::new(0),
                            suffix: suffix.into(),
                        },
                    })
                    .collect()
            };
            let prefix = if tools { 3 } else { 1 };
            query_work::capture(&fixture.store.lock().unwrap());
            fixture.checkpoint(&frames[..prefix]);
            fixture.frames = frames[prefix..].to_vec();
            let candidate = fixture.candidate();
            fixture.store.settle_model_turn(candidate).unwrap();
            samples.push((size, query_work::finish(&fixture.store.lock().unwrap())));
        }
        let baseline = &samples[0].1;
        assert!(
            baseline
                .keys()
                .any(|sql| sql.starts_with("INSERT INTO entries"))
        );
        assert!(
            baseline
                .keys()
                .any(|sql| sql.starts_with("INSERT INTO entries"))
        );
        for (history, statements) in &samples {
            assert_eq!(
                statements.len(),
                baseline.len(),
                "tools {tools}, history {history}"
            );
            for (sql, work) in statements {
                let first = &baseline[sql];
                assert_eq!(
                    work.calls, first.calls,
                    "tools {tools}, history {history}: {sql}"
                );
                assert!(
                    work.steps <= first.steps + 16,
                    "tools {tools}, history {history}, VM {} -> {}: {sql}",
                    first.steps,
                    work.steps
                );
                assert!(
                    work.scans <= first.scans + 2,
                    "tools {tools}, history {history}: {sql}"
                );
                assert_eq!(work.sorts, 0, "tools {tools}, history {history}: {sql}");
                assert_eq!(work.automatic, 0, "tools {tools}, history {history}: {sql}");
            }
        }
    }
}

#[test]
fn model_completion_never_updates_the_immutable_request_payload() {
    let fixture = FinalFixture::new();
    fixture.store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER forbid_completed_payload_update BEFORE UPDATE ON documents WHEN OLD.kind='request' BEGIN SELECT RAISE(ABORT,'immutable request payload updated'); END;").unwrap();
    fixture.settle().unwrap();
    let completed:Option<u64>=fixture.store.lock().unwrap().query_row("SELECT min(wire_sequence) FROM entries WHERE event_request_id=?1 AND event_kind='model_request_completed' AND event_owner_kind='agent'",[fixture.start.request_id.as_str()],|row|row.get(0)).unwrap();
    assert!(completed.is_some());
}

#[test]
fn required_result_survives_closing_and_reopen_once_at_followup_tail() {
    use rustx_transcript::message::types::{InboundKind, UserSource};
    for before_close in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("closing.db");
        let id = store().conversation_id().clone();
        let fixture = FinalFixture::with_store(Session::open(id.clone(), &path).unwrap());
        let mut result = draft("required result");
        result.kind = InboundKind::RequiredResult;
        result.source = UserSource::Runtime;
        result.correlation = Some("receiver:1".into());
        let closing = fixture.candidate();
        if before_close {
            let accepted = fixture.store.accept_inbound(result.clone()).unwrap();
            assert_eq!(accepted.message.kind, InboundKind::RequiredResult);
        }
        let mut queued = draft("independent task");
        queued.kind = InboundKind::QueuedMessage;
        let first = fixture.store.accept_inbound(queued).unwrap();
        fixture.store.settle_model_turn(closing).unwrap();
        let accepted = fixture.store.accept_inbound(result.clone()).unwrap();
        assert_eq!(accepted.retried, before_close);
        drop(fixture);
        let reopened = Session::open(id, &path).unwrap();
        for expected in [first.message_id, accepted.message_id] {
            let batch = reopened
                .select_pending_batch()
                .unwrap()
                .unwrap()
                .for_idle()
                .unwrap();
            assert_eq!(batch.items.len(), 1);
            assert_eq!(batch.items[0].message_id, expected);
            assert_eq!(batch.items[0].message.kind, InboundKind::QueuedMessage);
            let adopted = reopened.adopt_pending_batch(batch.watermark, None).unwrap();
            assert_eq!(adopted.items.len(), 1);
            assert_eq!(adopted.items[0].message_id, expected);
        }
        assert!(reopened.accept_inbound(result).unwrap().retried);
        assert!(reopened.select_pending_batch().unwrap().is_none());
    }
}

#[test]
fn uncommitted_result_survives_interrupted_attempt_and_repeated_recovery() {
    use rustx_transcript::message::types::{InboundKind, UserSource};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("interrupted.db");
    let id = store().conversation_id().clone();
    let fixture = FinalFixture::with_store(Session::open(id.clone(), &path).unwrap());
    let mut result = draft("waiting");
    result.kind = InboundKind::RequiredResult;
    result.source = UserSource::Runtime;
    let accepted = fixture.store.accept_inbound(result.clone()).unwrap();
    let adopted = fixture
        .store
        .adopt_pending_batch(accepted.sequence, Some(fixture.start.attempt_id.clone()))
        .unwrap();
    assert_eq!(adopted.items, [] as [crate::PendingInboundItem; 0]);
    drop(fixture);
    let reopened = Session::open(id, &path).unwrap();
    crate::recovery::attach(
        &reopened,
        &rustx_transcript::runtime::types::SystemClock,
        &[],
        false,
    )
    .unwrap();
    crate::recovery::attach(
        &reopened,
        &rustx_transcript::runtime::types::SystemClock,
        &[],
        false,
    )
    .unwrap();
    let selected = reopened
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_idle()
        .unwrap();
    assert_eq!(selected.items.len(), 1);
    assert_eq!(selected.items[0].message_id, accepted.message_id);
    assert_eq!(selected.items[0].message.kind, InboundKind::QueuedMessage);
    let later = reopened.accept_inbound(result).unwrap();
    assert_eq!(later.message.kind, InboundKind::QueuedMessage);
}

#[test]
fn producer_lanes_survive_settlement_stop_and_recovery() {
    use rustx_transcript::message::types::{InboundKind, ProducerTrigger as Trigger, UserSource};
    for (trigger, active_kind) in [
        (Trigger::Actionable, InboundKind::Message),
        (Trigger::Continuation, InboundKind::RequiredResult),
        (Trigger::Information, InboundKind::Inject),
        (Trigger::ScheduledPrompt, InboundKind::QueuedMessage),
    ] {
        for close in [false, true] {
            let store = store();
            let attempt = AttemptId::new("producer-attempt");
            let event = |id: &str, event| {
                envelope(store.conversation_id(), id, Some(attempt.clone()), event)
            };
            store
                .append_fixture_event(event(
                    "start",
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                ))
                .unwrap();
            let mut input = draft("producer");
            input.kind = trigger.inbound_kind();
            input.source = UserSource::Runtime;
            input.correlation = Some("result:1".into());
            let accepted = store.accept_inbound(input.clone()).unwrap();
            assert_eq!(accepted.message.kind, active_kind);
            let batch = store.select_pending_batch().unwrap().unwrap();
            assert_eq!(
                batch.for_step().is_some(),
                trigger != Trigger::ScheduledPrompt
            );
            store.stop_admission().unwrap();
            if close {
                store
                    .append_fixture_event(event(
                        "timeout",
                        RuntimeEvent::AttemptTimedOut {
                            attempt_id: attempt.clone(),
                        },
                    ))
                    .unwrap();
            } else {
                crate::recovery::attach(
                    &store,
                    &rustx_transcript::runtime::types::SystemClock,
                    &[],
                    false,
                )
                .unwrap();
            }
            let retried = store.accept_inbound(input).unwrap();
            assert!(retried.retried);
            assert_eq!(retried.message_id, accepted.message_id);
            assert!(store.admission_stopped().unwrap());
            let batch = store.select_pending_batch().unwrap().unwrap();
            assert_eq!(batch.items.len(), 1);
            assert_eq!(batch.items[0].delivery.as_ref().unwrap().trigger, trigger);
            assert_eq!(batch.for_idle().is_some(), trigger != Trigger::Information);
            assert_eq!(
                retried.message.kind,
                if trigger == Trigger::Information {
                    InboundKind::Inject
                } else {
                    InboundKind::QueuedMessage
                }
            );
        }
    }
}

#[test]
fn tool_intents_use_their_just_appended_call_coordinates() {
    let mut fixture = FinalFixture::new();
    fixture.frames = final_tool_frames(&mut fixture);
    let starts = [crate::work::ToolStart {
        id: ToolCallId::new("final-call"),
        resume: None,
    }];
    let mut candidate = fixture.candidate();
    candidate.start_tools = &starts;
    crate::sqlite::query_work::capture(&fixture.store.lock().unwrap());
    let result = fixture.store.settle_model_turn(candidate).unwrap();
    let statements = crate::sqlite::query_work::finish(&fixture.store.lock().unwrap());
    let TurnOutcome::Tools { intents, .. } = result.outcome else {
        panic!("expected tool intents")
    };
    assert_eq!(intents.len(), 2);
    let at = |event: &RuntimeEventEnvelope| {
        crate::sqlite::observation_statistics::trace_total(
            &fixture.store.lock().unwrap(),
            event.sequence,
        )
        .unwrap()
    };
    assert_eq!(at(&intents[0]), at(&result.canonical) + 1);
    assert_eq!(at(&intents[1]), at(&intents[0]));
    for event in intents {
        let receipt = event.tool_occurrence.as_ref().unwrap();
        assert_eq!(receipt.block_index.get(), 0);
        assert_eq!(receipt.ledger_position, 1);
        assert_eq!(receipt.tool_ordinal, 0);
        let historical = crate::sqlite::observation::tool_occurrence_receipt(
            &fixture.store.lock().unwrap(),
            &event,
        )
        .unwrap();
        assert_eq!(historical, event.tool_occurrence);
    }
    let owner_reads = statements
        .iter()
        .filter(|(sql, _)| {
            sql.contains("kind='tool_call_requested' AND wire_sequence<")
                || sql.contains("SELECT m.message_id,m.message_ordinal,b.key")
                || sql.contains("SELECT message_id,resolved_message_json FROM canonical_messages")
        })
        .map(|(_, work)| work.calls)
        .sum::<usize>();
    assert_eq!(owner_reads, 0);
}
fn authorized_round(fixture: &mut FinalFixture) -> crate::ToolRound {
    use rustx_transcript::message::types::{ToolCallOccurrenceRef, ToolMessageBlock};
    use rustx_transcript::tools::types::ToolResultContent;
    let MessageBlock::Assistant(assistant) = &mut fixture.message else {
        unreachable!()
    };
    let mut outputs = Vec::new();
    let mut starts = Vec::new();
    for (id, started) in [("early", true), ("denied", false), ("last", true)] {
        let call = ToolCall {
            id: ToolCallId::new(id),
            tool_id: ToolId::new("tool-bash"),
            name: "bash".into(),
            arguments: serde_json::json!({"command": "cat"}),
            arguments_error: None,
        };
        if started {
            starts.push(crate::work::ToolStart {
                id: call.id.clone(),
                resume: None,
            });
        }
        let mut result = success_result("引号 \"\\\n\u{0}水");
        result.content.push(ToolResultContent::Json {
            value: serde_json::json!({
                "n":[1.23e-12, -0.0, 0.34, 18_347_348_834_985_435_933_u64],
                "a\n\u{0}b": {"field":["\u{0}x","💡","\\\n"]},
                "id":id
            }),
        });
        outputs.push(crate::ToolOutput {
            message: ToolMessageBlock {
                id: MessageId::new(format!("result-{id}")),
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                occurrence: ToolCallOccurrenceRef::new(
                    assistant.id.clone(),
                    ContentBlockIndex::new(u32::try_from(assistant.content.len()).unwrap()),
                ),
                result: Arc::new(result),
            },
            completion: (id == "last").then(Vec::new),
        });
        assistant
            .content
            .push(AssistantContentBlock::ToolCall(call));
    }
    fixture.frames.clear();
    let mut settlement = fixture.candidate();
    settlement.start_tools = &starts;
    let TurnOutcome::Tools { mut order, .. } =
        fixture.store.settle_model_turn(settlement).unwrap().outcome
    else {
        panic!("expected tools");
    };
    fixture
        .store
        .complete_sibling(&mut order, 0, vec![], outputs[0].message.result.clone())
        .unwrap();
    crate::ToolRound {
        order,
        outputs,
        advance: true,
        code_mode_store: None,
    }
}

#[test]
fn live_tool_batch_uses_one_owner_and_keeps_early_and_denied_slots_distinct() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("batch.db");
    let scope = ConversationId::generate();
    let mut fixture = FinalFixture::with_store(Session::open(scope.clone(), &db).unwrap());
    let round = authorized_round(&mut fixture);
    let position = round.order.ledger_position;
    assert_eq!(
        fixture.store.tool_input(&round.order).unwrap().cut.ledger.0,
        position - 1
    );
    let pending = fixture.store.unsettled_canonical_tool_calls(None).unwrap();
    assert_eq!(pending.len(), round.order.call_count());
    for (i, (occurrence, id)) in pending.iter().enumerate() {
        assert_eq!(occurrence, round.order.occurrence(i));
        assert_eq!(id, &round.outputs[i].message.tool_call_id);
    }
    let work = fixture.store.open_work().unwrap();
    assert!(!work.has_imports);
    assert!(matches!(
        work.task.unwrap().step,
        crate::work::Step::Tools { .. }
    ));
    assert_eq!(
        fixture.store.auxiliary_history().unwrap().0.cut.ledger.0,
        position - 1
    );
    let expected = round
        .outputs
        .iter()
        .map(|output| MessageBlock::Tool(output.message.clone()))
        .collect::<Vec<_>>();
    crate::sqlite::query_work::capture(&fixture.store.lock().unwrap());
    let (events, receipts) = fixture
        .store
        .settle_tools(round, crate::hooks::ToolBatchHooks::None)
        .unwrap();
    let sql = crate::sqlite::query_work::finish(&fixture.store.lock().unwrap());
    assert!(!sql.contains_key(crate::sqlite::reading::CUT_SQL));
    assert_eq!(
        sql.iter()
            .filter(|(sql, _)| sql.starts_with("UPDATE conversations SET"))
            .map(|(_, work)| work.calls)
            .sum::<usize>(),
        1
    );
    assert_eq!(
        fixture.store.unsettled_canonical_tool_calls(None).unwrap(),
        []
    );
    let last_cut = &events
        .last()
        .unwrap()
        .observation
        .native_batch()
        .unwrap()
        .read_cut;
    assert_eq!(*last_cut, fixture.store.observation_read_cut().unwrap());
    assert_eq!(
        fixture.store.auxiliary_history().unwrap().0.cut.ledger.0,
        position + 3
    );
    assert_eq!(receipts.len(), 3);
    assert_eq!(events.len(), 6);
    assert!(
        matches!(&events[0].event,RuntimeEvent::ToolExecutionCompleted{tool_call_id,..} if tool_call_id.as_str()=="last")
    );
    for (event, ordinal) in events.iter().zip([2, 0, 1, 2]) {
        let actual = event.tool_occurrence.as_ref().unwrap();
        assert_eq!(actual.ledger_position, 1);
        assert_eq!(actual.tool_ordinal, ordinal);
        assert_eq!(u64::from(actual.block_index.get()), ordinal + 1);
        let historical = crate::sqlite::observation::tool_occurrence_receipt(
            &fixture.store.lock().unwrap(),
            event,
        )
        .unwrap();
        assert_eq!(historical, event.tool_occurrence);
    }
    assert!(matches!(&events[4].event, RuntimeEvent::TurnCompleted));
    assert!(matches!(&events[5].event, RuntimeEvent::TurnStarted));
    assert_eq!(events[5].turn_id, Some(TurnId::new("2")));
    assert!(!sql.keys().any(|sql|sql.contains("SELECT m.message_id,m.message_ordinal,b.key")
        || sql.contains("SELECT message_ordinal,resolved_message_json FROM canonical_messages WHERE message_id")));
    drop(fixture);
    let session = Session::open(scope, &db).unwrap();
    assert_eq!(&session.load_canonical().unwrap()[1..], expected);
    let count: u32 = session
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM entries WHERE tool_result_position IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn tool_batch_rejects_a_foreign_or_incomplete_round_before_publication() {
    for bad in 0..7 {
        let mut fixture = FinalFixture::new();
        let mut round = authorized_round(&mut fixture);
        let before = fixture.store.read_events(None, 128).unwrap().events.len();
        match bad {
            0 => {
                round.outputs[2].message.occurrence.assistant_message_id =
                    MessageId::new("another-turn");
            }
            1 => round.outputs[2].message.tool_call_id = ToolCallId::new("foreign"),
            2 => round.outputs.swap(0, 1),
            3 => round.outputs[1].message.tool_id = ToolId::new("other"),
            4 => {
                round.outputs.pop();
            }
            5 => round.outputs[0].message.occurrence.block_index = ContentBlockIndex::new(2),
            _ => round.outputs[2].completion = Some(vec![RuntimeEvent::TurnCompleted]),
        }
        assert!(matches!(
            fixture
                .store
                .settle_tools(round, crate::hooks::ToolBatchHooks::None),
            Err(StoreError::InvalidReference(_))
        ));
        assert_eq!(
            fixture.store.read_events(None, 128).unwrap().events.len(),
            before
        );
        assert_eq!(fixture.store.load_canonical().unwrap().len(), 1);
    }
}

#[test]
fn workflow_correction_commits_the_next_turn_and_spent_allowance_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workflow.sqlite");
    let id = ConversationId::generate();
    let fixture = FinalFixture::with_store(Session::open(id.clone(), &path).unwrap());
    let store = &fixture.store;
    fixture.checkpoint(&fixture.frames);
    let before = store.event_high_watermark().unwrap();
    let reject = || store.correct_workflow_output(&fixture.start, fixture.candidate().provider);
    store.arm_fail_event_times(1);
    assert!(reject().is_err());
    {
        let reopened = Session::open(id.clone(), &path).unwrap();
        assert_eq!(reopened.workflow_correction_turn().unwrap(), None);
        assert_eq!(reopened.event_high_watermark().unwrap(), before);
        assert_eq!(
            reopened.load_unsettled_publication_streams().unwrap(),
            std::slice::from_ref(&fixture.start)
        );
        assert!(matches!(
            reopened.dispatch_state(None).unwrap().task.unwrap().step,
            crate::work::Step::Request { .. }
        ));
    }

    let (provider, turn) = reject().unwrap();
    assert_eq!(provider.sequence, before + 1);
    let turn = turn.unwrap();
    assert_eq!(turn.sequence, before + 2);
    assert!(provider.observation.is_some() && turn.observation.is_some());
    assert!(
        reject().is_err(),
        "stale completion cannot spend another correction"
    );
    let owner = fixture.start.attempt_id.clone();
    drop(fixture);
    let reopened = Session::open(id, &path).unwrap();
    assert_eq!(reopened.workflow_correction_turn().unwrap(), Some(1));
    assert_eq!(reopened.event_high_watermark().unwrap(), before + 2);
    assert_eq!(reopened.load_unsettled_publication_streams().unwrap(), []);
    assert_eq!(reopened.load_canonical().unwrap(), []);
    let state = reopened.dispatch_state(None).unwrap();
    let task = state.task.unwrap();
    assert_eq!(task.closed_turn, 1);
    assert!(matches!(task.step, crate::work::Step::Begin { .. }));
    let report = crate::recovery::inspection::recover(
        &reopened,
        &rustx_transcript::runtime::types::SystemClock,
    )
    .unwrap();
    assert_eq!(report.committed.attempt_terminal, Some(owner));
    assert!(reopened.dispatch_state(None).unwrap().task.is_none());
    assert_eq!(reopened.workflow_correction_turn().unwrap(), Some(1));
}
