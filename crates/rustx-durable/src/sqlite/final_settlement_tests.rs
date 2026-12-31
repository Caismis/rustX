use crate::hooks::{HookClaimResult, HookStore};
use crate::observation::EnvelopeNativeObservation;
use crate::{CommittedModelTurn, ModelTurnBoundary, ModelTurnSettlement};
use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome, HookPhase};

#[test]
fn after_run_is_atomic_with_both_completion_paths_and_reopens_without_redispatch() {
    for through_stop in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("observer.sqlite");
        let id = ConversationId::generate();
        let fixture =
            FinalFixture::with_store(SqliteConversationStore::open(id.clone(), &path).unwrap());
        let mut plan = crate::sqlite::hooks::tests::occurrence();
        plan.phase = HookPhase::AfterRun;
        plan.key = "after-run".into();
        plan.attempt_id = Some(fixture.start.attempt_id.clone());
        plan.turn_id = Some(fixture.start.turn_id.clone());
        plan.phase_budget_seconds = rustx_types::Seconds::from_millis(30_000);
        let mut invalid = plan.clone();
        invalid.rules[1].scoped_rule_id.clear();
        let mut candidate = fixture.candidate(None);
        if through_stop {
            let mut stop = plan.clone();
            stop.phase = HookPhase::Stop;
            stop.key = "stop".into();
            candidate.stop_hooks = Some(&stop);
            candidate.after_run_hooks = Some(&plan);
            let result = fixture.store.settle_model_turn(candidate).unwrap();
            assert!(result.boundary.unwrap().attempt_completed.is_none());
            assert!(fixture.store.unfinished_after_run().unwrap().is_none());
            let terminal = fixture.candidate(None).boundary.unwrap().attempt_completed;
            assert!(
                fixture
                    .store
                    .complete_after_stop(terminal.clone(), Some(&invalid))
                    .is_err()
            );
            assert!(fixture.store.stop_boundary().unwrap().is_some());
            assert!(
                fixture
                    .store
                    .read_hook_occurrence(&plan.key)
                    .unwrap()
                    .is_none()
            );
            fixture
                .store
                .complete_after_stop(terminal, Some(&plan))
                .unwrap();
            assert!(fixture.store.stop_boundary().unwrap().is_none());
        } else {
            candidate.after_run_hooks = Some(&invalid);
            assert!(fixture.store.settle_model_turn(candidate).is_err());
            assert!(
                fixture
                    .store
                    .read_hook_occurrence(&plan.key)
                    .unwrap()
                    .is_none()
            );
            let mut candidate = fixture.candidate(None);
            candidate.after_run_hooks = Some(&plan);
            let result = fixture.store.settle_model_turn(candidate).unwrap();
            assert!(result.boundary.unwrap().attempt_completed.is_some());
        }
        drop(fixture);
        verify_reopened_observers(id, &path, &plan);
    }
}

fn verify_reopened_observers(id: ConversationId, path: &std::path::Path, plan: &crate::hooks::HookOccurrence) {
        let store = SqliteConversationStore::open(id.clone(), path).unwrap();
        assert_eq!(store.unfinished_after_run().unwrap().as_ref(), Some(plan));
        let HookClaimResult::Claimed(lost) = store
            .claim_hook_run(&plan.key, 0, "old", Utc::now(), 0)
            .unwrap()
        else {
            panic!()
        };
        let HookClaimResult::Claimed(recorded) = store
            .claim_hook_run(&plan.key, 1, "old", Utc::now(), 0)
            .unwrap()
        else {
            panic!()
        };
        let outcome = HookOutcome::Returned {
            reply: HookDecision::Observe,
        };
        store
            .record_hook_result(&recorded.fence, &outcome, 0)
            .unwrap();
        drop(store);
        let store = SqliteConversationStore::open(id.clone(), path).unwrap();
        store.recover_hook_owner(&plan.key, "new").unwrap();
        assert!(store.record_hook_result(&lost.fence, &outcome, 0).is_err());
        let runs = store.read_hook_runs(&plan.key).unwrap();
        assert_eq!(runs[0].outcome, Some(HookOutcome::OutcomeUnknown));
        assert_eq!(runs[1].outcome, Some(outcome));
        for (index, run) in runs.iter().enumerate() {
            assert_eq!(
                store
                    .claim_hook_run(&plan.key, index, "new", Utc::now(), 0)
                    .unwrap(),
                HookClaimResult::AlreadyClaimed
            );
            store
                .settle_hook_run(run.fence.as_ref().unwrap(), HookDisposition::Observed)
                .unwrap();
        }
        drop(store);
        let store = SqliteConversationStore::open(id, path).unwrap();
        assert!(store.unfinished_after_run().unwrap().is_none());
}

struct FinalFixture {
    store: SqliteConversationStore,
    start: PublicationStreamStart,
    message: MessageBlock,
    frames: Vec<PublicationFrame>,
}
impl FinalFixture {
    fn new() -> Self {
        Self::with_store(store())
    }
    fn with_store(store: SqliteConversationStore) -> Self {
        store.initialize(&[]).unwrap();
        Self::with_initialized_store(store)
    }
    fn with_initialized_store(store: SqliteConversationStore) -> Self {
        let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
        crate::sqlite::bounded_work_tests::freeze_native_input(&store, &mut snapshot);
        store
            .append_event(envelope(
                store.conversation_id(),
                "attempt",
                Some(snapshot.identity.attempt_id.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: snapshot.identity.attempt_id.clone(),
                },
            ))
            .unwrap();
        let mut turn = envelope(
            store.conversation_id(),
            "turn-start",
            Some(snapshot.identity.attempt_id.clone()),
            RuntimeEvent::TurnStarted,
        );
        turn.turn_id = Some(snapshot.identity.turn.clone());
        store.append_event(turn).unwrap();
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

        let message = MessageBlock::Assistant(rustx_types::message::types::AssistantMessageBlock {
            aborted: false,
            id: start.message_id.clone(),
            content: vec![rustx_types::message::types::AssistantContentBlock::Text(
                rustx_types::message::content::TextBlock {
                    text: "final 水".into(),
                },
            )],
        });
        let frames = vec![PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 0,
            payload: rustx_publication::PublicationPayload::TextSuffix {
                block_index: rustx_types::message::types::ContentBlockIndex::new(0),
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
    fn candidate(&self, pending: Option<InboundSequence>) -> ModelTurnSettlement<'_> {
        let finish_reason = if matches!(&self.message, MessageBlock::Assistant(message) if message.content.iter().any(|block|matches!(block,AssistantContentBlock::ToolCall(_))))
        {
            ModelFinishReason::ToolCalls
        } else {
            ModelFinishReason::Stop
        };
        ModelTurnSettlement {
            start_tools: &[],
            pre_tool_hooks: None,
            stop_hooks: None,
            after_run_hooks: None,
            start: &self.start,
            provider: self.event(
                "provider",
                RuntimeEvent::ModelRequestCompleted {
                    owner: crate::model::snapshot::ModelRequestOwner::Agent { identity: rustx_types::model::snapshot::RequestIdentity { attempt_id: self.start.attempt_id.clone(), turn: self.start.turn_id.clone(), retry_number: 0 } },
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
            boundary: Some(ModelTurnBoundary {
                pending: pending.map(crate::BoundaryInput::Adopt),
                turn_completed: self.event("turn", RuntimeEvent::TurnCompleted),
                attempt_completed: self.event(
                    "terminal",
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: self.start.attempt_id.clone(),
                        finish_reason,
                    },
                ),
            }),
        }
    }
    fn settle(
        &self,
        pending: Option<InboundSequence>,
    ) -> Result<CommittedModelTurn, ConversationStoreError> {
        self.store.settle_model_turn(self.candidate(pending))
    }
}

fn additional_publication_start(
    store: &SqliteConversationStore,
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
        .append_event(envelope(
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
    store.append_event(turn).unwrap();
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
    let next = additional_publication_start(&fixture.store, "next-generation", "1");
    fixture
        .store
        .hold_publication_frames(&fixture.start, &[live_frame(&fixture.start, "abandoned")])
        .unwrap();

    let (receipts, began) = fixture
        .store
        .hold_publication_frames(&next, &[live_frame(&next, "current")])
        .expect("the next generation is not blocked by an abandoned prefix");
    assert!(began);
    assert_eq!(receipts.len(), 1);
}

#[test]
fn committed_prefix_retirement_failure_poisons_the_store() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(&fixture.start, &fixture.frames)
        .unwrap();
    let connection = fixture.store.lock().unwrap();
    connection
        .execute(
            "INSERT INTO submissions(conversation_id,channel,inbound_sequence,correlation,status,record)
             SELECT id,'inbound',99,'force-retirement','adopted',json_object('id','force-retirement-message') FROM conversations WHERE rowid=1",
            [],
        )
        .unwrap();
    connection
        .execute_batch("DROP TABLE document_revisions")
        .unwrap();
    drop(connection);

    assert!(
        fixture.store.lock().is_err(),
        "a failed committed-prefix query must surface as a poisoned store"
    );
}

#[test]
fn live_publication_reads_do_not_wait_for_the_writer_lease() {
    let fixture = FinalFixture::new();
    fixture
        .store
        .hold_publication_frames(&fixture.start, &fixture.frames)
        .unwrap();
    let start = fixture.start.clone();
    let store = Arc::new(fixture.store);
    let source = rustx_types::observation::content::ContentSource::LivePublicationPrefix {
        component: rustx_types::observation::content::PublicationContentComponent::Payload,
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
        let result = store.live_block_header_page(&source, 1, 0, 1).map(|page| page.total);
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
        .hold_publication_frames(&fixture.start, &fixture.frames)
        .unwrap();

    let receipts = fixture
        .store
        .stage_publication_frames(&fixture.start, &fixture.frames)
        .expect("the fixture helper does not stage the held prefix twice");
    assert_eq!(receipts.len(), 1);
    let connection = fixture.store.lock().unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM document_revisions WHERE kind='live' AND form='delta' AND key=?1",
                [fixture.start.stream_id.as_str()],
                |row| row.get::<_, u64>(0),
            )
            .unwrap(),
        1
    );
}

fn forbid_final_staging(fixture: &FinalFixture) {
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_final_staging BEFORE INSERT ON document_revisions WHEN NEW.kind='live' AND NEW.form='delta' BEGIN SELECT RAISE(FAIL,'final staging must not be retained'); END;",
    ).unwrap();
}

#[test]
fn final_model_settlement_reads_members_from_committed_messages() {
    let fixture = FinalFixture::new();
    let committed = fixture.settle(None).unwrap();
    let through = fixture.store.observation_read_cut().unwrap().read.journal;
    let counts = observation_members::members(
        &fixture.store.lock().unwrap(),
        &fixture.start.attempt_id,
        through,
    ).unwrap();
    assert_eq!(counts.message_count, 1);
    assert!(counts.completed_response);
    assert_eq!(fixture.store.load_canonical().unwrap(), vec![fixture.message]);
    assert!(committed.provider.observation.is_some());
}

#[test]
fn final_model_text_reopens_without_transient_frame_or_live_content_writes() {
    for terminal_only in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("final-text.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture = FinalFixture::with_store(
            SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
        );
        if terminal_only {
            let receipts = fixture
                .store
                .stage_publication_frames(&fixture.start, &fixture.frames)
                .unwrap();
            assert!(receipts.iter().all(|receipt| !receipt.unavailable));
            fixture.frames[0].sequence = 1;
            fixture.frames[0].payload = PublicationPayload::TerminalOnly;
        }
        forbid_final_staging(&fixture);
        fixture.settle(None).unwrap();
        let expected = fixture.message.clone();
        let stream_id = fixture.start.stream_id.clone();
        drop(fixture);
        let reopened = SqliteConversationStore::open_existing(conversation, &path).unwrap();
        assert_eq!(reopened.load_canonical().unwrap(), vec![expected]);
        let connection = reopened.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM document_revisions WHERE kind='live' AND form='delta'", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        let terminal = u64::from(terminal_only);
        let record = super::publication::document::read(&connection, &stream_id).unwrap().unwrap();
        assert_eq!(record.terminal_sequence, Some(terminal));
        assert_eq!(record.settlement, Some(PublicationSettlement::Canonical));
    }
}

fn final_tool_frames(fixture: &mut FinalFixture) -> Vec<PublicationFrame> {
    let call = ToolCall {
        id: ToolCallId::new("final-call"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({"z":2,"a":"水"}),
        arguments_error: None,
    };
    let block_index = ContentBlockIndex::new(0);
    let mut payloads = vec![PublicationPayload::ProposedToolCallStarted {
        block_index,
        call: rustx_types::tools::types::ToolCallStart {
            id: call.id.clone(),
            tool_id: call.tool_id.clone(),
            name: call.name.clone(),
        },
    }];
    for suffix in ["{ \"z\":", " 2, \"a\":", " \"水\" }"] {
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
fn final_model_tool_raw_suffixes_reopen_with_or_without_a_checkpoint() {
    for prefix in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("final-tool.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture = FinalFixture::with_store(
            SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
        );
        let frames = final_tool_frames(&mut fixture);
        if prefix {
            let receipts = fixture
                .store
                .stage_publication_frames(&fixture.start, &frames[..3])
                .unwrap();
            assert!(receipts.iter().all(|receipt| !receipt.unavailable));
            fixture.frames = frames[3..].to_vec();
        } else {
            fixture.frames = frames;
        }
        forbid_final_staging(&fixture);
        let frontier = fixture.store.presentation_frontier().unwrap();
        fixture.store.lock().unwrap().execute_batch("CREATE TRIGGER fail_final_raw BEFORE INSERT ON entries WHEN NEW.raw_tool_arguments!='{}' BEGIN SELECT RAISE(FAIL,'mandatory raw retention'); END;").unwrap();
        let mut candidate = fixture.candidate(None);
        candidate.boundary = None;
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        {
            let connection = fixture.store.lock().unwrap();
            assert_eq!(
                connection
                    .query_row("SELECT COUNT(*) FROM document_revisions WHERE kind='live' AND form='delta'", [], |row| row
                        .get::<_, u64>(0))
                    .unwrap(),
                u64::from(prefix)
            );
            let record = super::publication::document::read(&connection, &fixture.start.stream_id).unwrap();
            assert_eq!(record.is_some(), prefix);
            if let Some(record) = record {
                assert_eq!((record.terminal_sequence, record.settlement), (None, None));
            }
            connection
                .execute_batch("DROP TRIGGER fail_final_raw;")
                .unwrap();
        }
        let mut candidate = fixture.candidate(None);
        candidate.boundary = None;
        fixture.store.settle_model_turn(candidate).unwrap();
        let message = fixture.message.clone();
        drop(fixture);
        let reopened = SqliteConversationStore::open_existing(conversation, &path).unwrap();
        assert_eq!(reopened.load_canonical().unwrap(), vec![message.clone()]);
        let connection = reopened.lock().unwrap();
        let raw = content::canonical_raw_arguments(&connection, &[message]).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM document_revisions WHERE kind='live' AND form='delta'", [], |row| row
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
        assert!(fixture.settle(None).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        let connection = fixture.store.lock().unwrap();
        assert!(super::publication::document::read(&connection, &fixture.start.stream_id).unwrap().is_none());

    }
}


#[test]
fn final_model_commit_contains_ordered_facts_and_readable_canonical_output() {
    use base64::Engine as _;
    let fixture = FinalFixture::new();
    let result = fixture.settle(None).unwrap();
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        vec![fixture.message.clone()]
    );
    assert!(result.provider.sequence < result.canonical.sequence);
    let boundary = result.boundary.unwrap();
    assert!(boundary.adopted.is_none());
    assert!(result.canonical.sequence < boundary.turn_completed.sequence);
    let terminal = boundary.attempt_completed.unwrap();
    assert!(boundary.turn_completed.sequence < terminal.sequence);
    assert!(
        terminal.turn_id.is_none(),
        "Attempt terminal is not a Turn fact"
    );
    let source = rustx_types::observation::content::ContentSource::CanonicalMessageBlock {
        component: rustx_types::observation::content::CanonicalContentComponent::Payload,
        locator: rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
            message_id: fixture.start.message_id.clone(),
        },
        block_index: rustx_types::message::types::ContentBlockIndex::new(0),
    };
    let reference = fixture
        .store
        .content_descriptor(
            &source,
            rustx_types::observation::content::ContentRepresentation::Utf8Text,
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
    assert_eq!(fixture
            .store
            .load_unsettled_publication_streams()
            .unwrap(), [] as [rustx_publication::frame::PublicationStreamRecord; 0]);
    assert!(
        fixture.settle(None).is_err(),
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
        assert!(fixture.settle(None).is_err());
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        let streams = fixture.store.load_unsettled_publication_streams().unwrap();
        assert!(
            streams.is_empty(),
            "first-write admission rolls back with output"
        );
        let connection = fixture.store.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM document_revisions WHERE kind='live' AND form='delta'", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        drop(connection);
        assert!(
            fixture.settle(None).is_ok(),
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
    let committed = SqliteConversationStore::open(conversation, path).unwrap();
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
        let record = super::publication::document::read(&connection, &start.stream_id)
            .unwrap()
            .expect("committed publication record must exist after reopen");
        assert_eq!(record.terminal_sequence, Some(0));
        assert_eq!(record.settlement, Some(PublicationSettlement::Canonical));
    }

    let event_count_before_dup = events.len();
    let dup_fixture = FinalFixture {
        store: committed,
        start,
        message,
        frames,
    };
    let Err(dup_err) = dup_fixture.settle(watermark) else {
        panic!("duplicate settlement after reopen must fail");
    };
    assert!(
        matches!(dup_err, ConversationStoreError::PublicationViolation(_)),
        "expected PublicationViolation on duplicate settlement, got {dup_err:?}"
    );
    assert_eq!(
        dup_fixture.store.read_events(None, 64).unwrap().events.len(),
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
        let fixture = FinalFixture::with_store(
            SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
        );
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
        assert!(fixture.settle(watermark).is_err());

        let start = fixture.start.clone();
        let message = fixture.message.clone();
        let frames = fixture.frames.clone();
        drop(fixture);

        let reopened = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        assert_eq!(
            reopened.load_canonical().unwrap(),
            [] as [rustx_types::message::types::MessageBlock; 0],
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
        retry_fixture.settle(watermark).unwrap();
        drop(retry_fixture);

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
    store: &SqliteConversationStore,
    mut selected: Vec<crate::PendingInboundItem>,
    adopted: &[crate::PendingInboundItem],
) {
    for item in &mut selected {
        assert!(item.transcript_cursor.is_none());
        item.transcript_cursor = Some(store.message_transcript_cursor(&item.message_id).unwrap().unwrap());
    }
    assert_eq!(adopted, selected);
}

#[test]
fn final_model_adopts_finite_pending_order_without_terminal_and_assigns_cursors() {
    let fixture = FinalFixture::new();
    let first = fixture.store.accept_inbound(draft("first")).unwrap();
    let second = fixture.store.accept_inbound(draft("second")).unwrap();
    let batch = fixture.store.select_pending_batch().unwrap().unwrap();
    let third = fixture
        .store
        .accept_inbound(draft("arrived after selection"))
        .unwrap();
    let all_pending = fixture.store.load_pending().unwrap();
    let frontier = fixture.store.presentation_frontier().unwrap();
    assert!(
        fixture.settle(None).is_err(),
        "empty boundary cannot consume or ignore pending input"
    );
    assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
    fixture.store.arm_fail_next_adopt_commit();
    assert!(fixture.settle(Some(batch.watermark)).is_err());
    assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
    assert_eq!(fixture.store.load_pending().unwrap(), all_pending);
    let result = fixture.settle(Some(batch.watermark)).unwrap();
    let boundary = result.boundary.unwrap();
    assert!(boundary.attempt_completed.is_none());
    let adopted = boundary.adopted.unwrap();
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
        queued.kind = rustx_types::message::types::InboundKind::QueuedMessage;
        let queued = fixture.store.accept_inbound(queued).unwrap();
        let steering = steer.then(|| fixture.store.accept_inbound(draft("steer")).unwrap());
        let committed = fixture.settle(steering.as_ref().map(|item| item.sequence)).unwrap();
        let boundary = committed.boundary.unwrap();
        assert_eq!(boundary.attempt_completed.is_none(), steer);
        if let Some(steering) = steering {
            let items = boundary.adopted.unwrap().items;
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].message_id, steering.message_id);
            assert!(steering.transcript_cursor.is_none());
            assert_eq!(items[0].transcript_cursor.unwrap(), fixture.store.message_transcript_cursor(&steering.message_id).unwrap().unwrap());
        }
        let remaining = fixture.store.load_pending().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].message_id, queued.message_id);
        assert_eq!(remaining[0].transcript_cursor, queued.transcript_cursor);
        fixture.store.adopt_pending_batch(queued.sequence, None).unwrap();
        let canonical = fixture.store.load_canonical().unwrap();
        assert!(matches!(canonical.last(), Some(MessageBlock::User(user))
            if user.id == queued.message_id && user.kind == rustx_types::message::types::InboundKind::Message));
    }
}

#[test]
fn final_model_rejects_foreign_envelopes_and_wrong_terminal_without_partial_facts() {
    for fault in 0..4 {
        let fixture = FinalFixture::new();
        let frontier = fixture.store.presentation_frontier().unwrap();
        let mut candidate = fixture.candidate(None);
        match fault {
            0 => candidate.provider.turn_id = Some(TurnId::new("foreign")),
            1 => candidate.canonical.attempt_id = Some(AttemptId::new("foreign")),
            2 => {
                candidate.boundary.as_mut().unwrap().attempt_completed.event =
                    RuntimeEvent::AttemptCancelled {
                        attempt_id: fixture.start.attempt_id.clone(),
                        reason: rustx_types::runtime::types::CancellationReason::UserRequested,
                    };
            }
            _ => {
                candidate
                    .boundary
                    .as_mut()
                    .unwrap()
                    .attempt_completed
                    .turn_id = Some(fixture.start.turn_id.clone());
            }
        }
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        assert_eq!(fixture
                .store
                .load_unsettled_publication_streams()
                .unwrap(), [] as [rustx_publication::frame::PublicationStreamRecord; 0]);
    }
}

fn final_family_events(result: &CommittedModelTurn) -> Vec<&RuntimeEventEnvelope> {
    let mut events = vec![&result.provider, &result.canonical];
    if let Some(boundary) = &result.boundary {
        events.push(&boundary.turn_completed);
        if let Some(terminal) = &boundary.attempt_completed {
            events.push(terminal);
        }
        if let Some(adoption) = boundary
            .adopted
            .as_ref()
            .and_then(|adopted| adopted.adoption.as_ref())
        {
            events.push(adoption);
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
    assert_eq!(
        result.canonical_receipt.observation.native_release_sequence,
        Some(last)
    );
    assert_eq!(
        shared.canonical.as_ref().unwrap().journal_range,
        shared.journal_range
    );
    assert_eq!(
        shared.canonical.as_ref().unwrap().native_release_sequence,
        Some(last)
    );
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.sequence, result.provider.sequence + index as u64);
        assert!(Arc::ptr_eq(&shared, &event.observation.native_arc().unwrap()));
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
        let mut candidate = fixture.candidate(None);
        if tools {
            candidate.boundary = None;
        }
        let result = fixture.store.settle_model_turn(candidate).unwrap();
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
            &result.canonical_receipt.observation
        ));
        assert_eq!(assistant.count, 1);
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
    let remaining = fixture.store.accept_inbound(draft("not selected")).unwrap();
    let result = fixture.settle(Some(selected.watermark)).unwrap();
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
    let committed = result.boundary.as_ref().unwrap().adopted.as_ref().unwrap();
    assert_adopted_items(&fixture.store, selected.items, &committed.items);
    assert!(
        result
            .boundary
            .as_ref()
            .unwrap()
            .attempt_completed
            .is_none()
    );
    assert!(
        committed
            .canonical_receipts
            .iter()
            .all(|receipt| Arc::ptr_eq(canonical, &receipt.observation))
    );
    let release = shared.canonical.as_ref().unwrap();
    assert_eq!(
        (
            release.first_position,
            release.last_position,
            release.count,
        ),
        (1, 13, 13)
    );
    assert_eq!(release.head, canonical.head);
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
    assert!(fixture.store.message_transcript_cursor(&remaining.message_id).unwrap().is_none());
}

#[test]
fn final_model_missing_or_corrupt_family_witness_never_restores_partial_receipts() {
    for member in 1..=4 {
        for bytes in ["NULL", "x'7b'"] {
            let fixture = FinalFixture::new();
            let before = fixture.store.presentation_frontier().unwrap();
            let sequence = before + member;
            fixture.store.lock().unwrap().execute_batch(&format!(
                "CREATE TRIGGER damage_final_witness AFTER UPDATE OF observation_witness ON entries WHEN NEW.wire_sequence={sequence} AND NEW.observation_witness IS NOT NULL BEGIN UPDATE entries SET observation_witness={bytes} WHERE wire_sequence=NEW.wire_sequence; END;"
            )).unwrap();
            let result = fixture.settle(None).unwrap();
            let last = result
                .boundary
                .as_ref()
                .unwrap()
                .attempt_completed
                .as_ref()
                .unwrap()
                .sequence;
            assert!(
                final_family_events(&result)
                    .iter()
                    .all(|event| event.observation.is_none()),
                "damaged member {member}: {bytes}"
            );
            assert_eq!(
                result.canonical_receipt.observation.native_release_sequence,
                Some(last)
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
    let selected = fixture.store.select_pending_batch().unwrap().unwrap();
    fixture.store.accept_inbound(draft("retained pending")).unwrap();
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER damage_final_pending AFTER UPDATE OF observation_witness ON entries WHEN json_extract(NEW.event_json,'$.event.type')='inbound_turn_adopted' BEGIN UPDATE submissions SET record=json_object('id','damaged') WHERE channel='inbound' AND status='queued'; END;"
    ).unwrap();
    let result = fixture.settle(Some(selected.watermark)).unwrap();
    let shared = result.provider.observation.native_arc().unwrap();
    assert!(shared.source_unavailable);
    assert!(shared.pending.is_none());
    assert!(
        final_family_events(&result)
            .iter()
            .all(|event| Arc::ptr_eq(&shared, &event.observation.native_arc().unwrap()))
    );
    assert!(
        result
            .boundary
            .as_ref()
            .unwrap()
            .adopted
            .as_ref()
            .unwrap()
            .pending_observation
            .is_none()
    );
    assert_eq!(
        result.canonical_receipt.observation.native_release_sequence,
        shared.journal_range.map(|(_, last)| last)
    );
    assert!(fixture.store.load_pending().is_err());
    assert_eq!(fixture.store.load_canonical().unwrap().len(), 2);
}

#[test]
fn final_model_settlement_reads_and_decodes_one_configuration_with_or_without_live_prefix() {
    for live_prefix in [false, true] {
        let mut fixture = FinalFixture::new();
        if live_prefix {
            fixture
                .store
                .stage_publication_frames(&fixture.start, &fixture.frames)
                .unwrap();
            fixture.frames[0].sequence = 1;
            fixture.frames[0].payload = PublicationPayload::TerminalOnly;
        }
        let bytes: usize = fixture
            .store
            .lock()
            .unwrap()
            .query_row(
                "SELECT sum(octet_length(content)) FROM document_revisions WHERE kind IN ('system-prompt','tool-catalog')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
        configuration::CONFIGURATION_READ_WORK.with(|work| work.set((0, 0)));
        configuration::CONFIGURATION_BYTE_PROBES.with(|work| work.set(0));
        fixture.settle(None).unwrap();
        assert_eq!(
            configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            1
        );
        assert_eq!(
            configuration::CONFIGURATION_READ_WORK.with(std::cell::Cell::get),
            (1, bytes)
        );
        // Fresh first-write admission adds a validation, but all subsequent
        // native boundaries compare the live SQLite bytes instead of decoding.
        assert_eq!(
            configuration::CONFIGURATION_BYTE_PROBES.with(std::cell::Cell::get),
            if live_prefix { 3 } else { 4 }
        );
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            vec![fixture.message.clone()]
        );
    }
}

#[test]
fn final_model_settlement_configuration_trigger_rejects_even_coherent_corruption_and_rolls_back() {
    for coherent in [false, true] {
        let fixture = FinalFixture::new();
        let original = fixture
            .store
            .load_request_snapshot(&fixture.start.request_id)
            .unwrap();
        let frontier = fixture.store.presentation_frontier().unwrap();
        let original_cells: (String, String, String, String) = {
            let connection = fixture.store.lock().unwrap();
            let (prompt_digest, configuration, metadata, manifest): (String, String, String, String) = connection.query_row(
                "SELECT c.key,c.content,r.content->'$.snapshot',r.content->>'$.manifest_digest' FROM document_revisions r JOIN document_revisions c ON c.scope=r.scope AND c.kind='system-prompt' AND c.key=r.content->>'$.snapshot.prompt_digest' WHERE r.kind='request' AND r.key=?1",
                [fixture.start.request_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).unwrap();
            let invalid =
                r#"{"effective_system_prompt":false,"system_sections":[]}"#;
            let mut hash = Sha256::new();
            hash.update(b"rustx-native-request-configuration-v1\0");
            hash.update(invalid.as_bytes());
            let digest = if coherent {
                format!("{:x}", hash.finalize())
            } else {
                prompt_digest.clone()
            };
            let mut changed: serde_json::Value = serde_json::from_str(&metadata).unwrap();
            changed["prompt_digest"] = serde_json::json!(digest);
            let changed = serde_json::to_string(&changed).unwrap();
            let input_digest = stored_input_digest(&connection, &fixture.start.request_id);
            let changed_manifest = stored_snapshot_digest(&changed, &input_digest);
            connection.execute_batch(
                "CREATE TABLE invalid_configuration_trigger(digest TEXT,payload TEXT,metadata TEXT,manifest TEXT);
                 CREATE TRIGGER invalidate_final_configuration AFTER INSERT ON entries WHEN json_extract(NEW.event_json,'$.event.type')='model_request_completed' BEGIN
                   UPDATE document_revisions SET key=(SELECT digest FROM invalid_configuration_trigger),content=(SELECT payload FROM invalid_configuration_trigger) WHERE kind='system-prompt';
                   UPDATE document_revisions SET content=json_set(content,'$.snapshot',json((SELECT metadata FROM invalid_configuration_trigger))) WHERE kind='request';
                   UPDATE document_revisions SET content=json_set(content,'$.manifest_digest',(SELECT manifest FROM invalid_configuration_trigger)) WHERE kind='request';
                 END;",
            ).unwrap();
            connection
                .execute(
                    "INSERT INTO invalid_configuration_trigger VALUES(?1,?2,?3,?4)",
                    params![digest, invalid, changed, changed_manifest],
                )
                .unwrap();
            (prompt_digest, configuration, metadata, manifest)
        };
        assert!(fixture.settle(None).is_err(), "coherent={coherent}");
        assert_eq!(
            fixture
                .store
                .load_request_snapshot(&fixture.start.request_id)
                .unwrap(),
            original
        );
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        {
            let connection = fixture.store.lock().unwrap();
            let current: (String, String, String, String) = connection.query_row(
                "SELECT c.key,c.content,r.content->'$.snapshot',r.content->>'$.manifest_digest' FROM document_revisions r JOIN document_revisions c ON c.scope=r.scope AND c.kind='system-prompt' AND c.key=r.content->>'$.snapshot.prompt_digest' WHERE r.kind='request' AND r.key=?1",
                [fixture.start.request_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).unwrap();
            assert_eq!(current, original_cells);
            assert_eq!(
                connection
                    .query_row("SELECT COUNT(*) FROM documents WHERE kind='live'", [], |row| row
                        .get::<_, u64>(0))
                    .unwrap(),
                0
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT min(wire_sequence) FROM entries WHERE event_request_id=?1 AND event_kind='model_request_completed' AND event_owner_kind='agent'",
                        [fixture.start.request_id.as_str()],
                        |row| row.get::<_, Option<u64>>(0)
                    )
                    .unwrap(),
                None
            );
            assert_eq!(connection.query_row("SELECT COUNT(*) FROM entries WHERE event_kind='model_request_completed'", [], |row| row.get::<_,u64>(0)).unwrap(), 0);
            connection
                .execute_batch("DROP TRIGGER invalidate_final_configuration")
                .unwrap();
        }
        fixture.settle(None).unwrap();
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
        let mut candidate = fixture.candidate(None);
        if tool {
            candidate.boundary = None;
        }
        let result = fixture.store.settle_model_turn(candidate).unwrap();
        let events = if tool { 3 } else { 4 };
        assert_eq!(*writes.lock().unwrap(), (events, 1));
        assert_eq!(event_insert::take_work(), (events, 0));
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
    fixture.store.lock().unwrap().execute_batch("ALTER TABLE entries ADD COLUMN reject_raw INTEGER CHECK(raw_tool_arguments='{}');").unwrap();
    let before = fixture.store.presentation_frontier().unwrap();
    let mut candidate = fixture.candidate(None);
    candidate.boundary = None;
    candidate.canonical.event_id = EventId::new("attempt");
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
    assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
    let mut candidate = fixture.candidate(None);
    candidate.boundary = None;
    assert!(fixture.store.settle_model_turn(candidate).is_err());
    assert_eq!(fixture.store.presentation_frontier().unwrap(), before);
    let connection = fixture.store.lock().unwrap();
    let leaked: (u64,u64,u64) = connection.query_row("SELECT (SELECT count(*) FROM documents WHERE kind='live'),(SELECT COUNT(message_ordinal) FROM entries WHERE raw_tool_arguments!='{}'),(SELECT count(*) FROM entries WHERE wire_sequence>3)", [], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(leaked, (0, 0, 0));
    connection
        .execute_batch("ALTER TABLE entries DROP COLUMN reject_raw;")
        .unwrap();
    drop(connection);
    let mut candidate = fixture.candidate(None);
    candidate.boundary = None;
    fixture.store.settle_model_turn(candidate).unwrap();
}

#[test]
fn prepared_final_derived_constraint_retry_retains_original_raw_exactly_once() {
    let mut fixture = FinalFixture::new();
    fixture.frames = final_tool_frames(&mut fixture);
    fixture.store.lock().unwrap().execute_batch("ALTER TABLE entries ADD COLUMN reject_assistant_coordinate INTEGER CHECK(observation_assistant_ledger IS NULL);").unwrap();
    event_insert::take_work();
    let mut candidate = fixture.candidate(None);
    candidate.boundary = None;
    let result = fixture.store.settle_model_turn(candidate).unwrap();
    assert_eq!(event_insert::take_work(), (2, 1));
    let connection = fixture.store.lock().unwrap();
    let raw = content::canonical_raw_arguments(&connection, std::slice::from_ref(&fixture.message))
        .unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
    assert!(result.canonical.observation.native_batch().unwrap().source_unavailable);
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

fn publication_display_rows(store: &SqliteConversationStore) -> Vec<Vec<rusqlite::types::Value>> {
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
                rustx_types::message::content::TextBlock { text: text.clone() },
            )];
            fixture.frames[0].payload = PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: text,
            };
        }
        let before = fixture.store.observation_read_cut().unwrap();
        observation::take_publication_capture_work();
        let mut candidate = fixture.candidate(None);
        if tool {
            candidate.boundary = None;
        }
        let committed = fixture.store.settle_model_turn(candidate).unwrap();
        assert!(
            !committed
                .canonical
                .observation.native_batch().unwrap()
                .source_unavailable,
            "{kind}"
        );
        assert_eq!(
            observation::take_publication_capture_work(),
            (1, 0),
            "{kind}"
        );
        let actual = publication_display_rows(&fixture.store);
        {
            let connection = fixture.store.lock().unwrap();
            observation::index::index_message(&connection, &fixture.message, Some(1)).unwrap();
        }
        assert_eq!(publication_display_rows(&fixture.store), actual, "{kind}");
        assert_eq!(fixture
                .store
                .transcript_header_page(&before, None, 32)
                .unwrap()
                .headers, [] as [crate::observation::TranscriptHeader; 0]);
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            vec![fixture.message.clone()]
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn publication_header_keeps_shared_failure_repair_and_custom_trigger_order() {
    for fault in [
        "header_before_t",
        "header_after_t",
        "trigger",
    ] {
        let prepared = FinalFixture::new();
        let original = FinalFixture::new();
        for fixture in [&prepared, &original] {
            let sql = match fault {
                "header_before_t" => {
                    "ALTER TABLE entries ADD COLUMN reject_early INTEGER CHECK(message_ordinal IS NULL OR header_json IS NULL OR json_extract(header_json,'$.transcript_cursor') IS NOT NULL)"
                }
                "header_after_t" => {
                    "ALTER TABLE entries ADD COLUMN reject_late INTEGER CHECK(message_ordinal IS NULL OR json_extract(header_json,'$.transcript_cursor') IS NULL)"
                }
                _ => {
                    "CREATE TEMP TRIGGER observe_publication_header AFTER UPDATE OF header_json ON entries BEGIN SELECT NEW.message_id; END"
                }
            };
            fixture.store.lock().unwrap().execute_batch(sql).unwrap();
        }
        original.store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER original_display_order AFTER INSERT ON entries BEGIN SELECT NEW.message_ordinal; END").unwrap();
        observation::take_publication_capture_work();
        let settle = |fixture: &FinalFixture| {
            fixture.store.settle_model_turn(fixture.candidate(None)).unwrap()
        };
        let actual = settle(&prepared);
        let work = observation::take_publication_capture_work();
        let expected = settle(&original);
        assert_eq!(
            publication_display_rows(&prepared.store),
            publication_display_rows(&original.store),
            "{fault}"
        );
        assert_eq!(
            actual
                .canonical
                .observation.native_batch().unwrap()
                .source_unavailable,
            expected
                .canonical
                .observation.native_batch().unwrap()
                .source_unavailable,
            "{fault}"
        );
        assert_eq!(
            prepared.store.load_canonical().unwrap(),
            original.store.load_canonical().unwrap()
        );
        assert_eq!(work, (1, 0), "{fault}");
        if fault == "header_before_t" {
            let connection = prepared.store.lock().unwrap();
            assert!(
                observation::message(&connection, prepared.message.id())
                    .unwrap()
                    .unwrap()
                    .transcript_cursor
                    .is_some()
            );
        }
    }
}

#[test]
fn bounded_work_staged_publication_and_final_settlement_sql() {
    use crate::sqlite::query_work::{self, HISTORY_SIZES};
    for tools in [false, true] {
        let mut samples = Vec::new();
        for size in HISTORY_SIZES.map(|size| size * 2) {
            let store = crate::sqlite::bounded_work_tests::history(size);
            let mut fixture = FinalFixture::with_initialized_store(store);
            let frames = if tools { final_tool_frames(&mut fixture) } else {
                ["final ", "水"].into_iter().enumerate().map(|(sequence, suffix)| PublicationFrame {
                    stream_id: fixture.start.stream_id.clone(), message_id: fixture.start.message_id.clone(), sequence: sequence as u64,
                    payload: PublicationPayload::TextSuffix { block_index: ContentBlockIndex::new(0), suffix: suffix.into() },
                }).collect()
            };
            let prefix = if tools { 3 } else { 1 };
            query_work::capture(&fixture.store.lock().unwrap());
            fixture.store.stage_publication_frames(&fixture.start, &frames[..prefix]).unwrap();
            fixture.frames = frames[prefix..].to_vec();
            let mut candidate = fixture.candidate(None);
            if tools { candidate.boundary = None; }
            fixture.store.settle_model_turn(candidate).unwrap();
            samples.push((size, query_work::finish(&fixture.store.lock().unwrap())));
        }
        let baseline = &samples[0].1;
        assert!(baseline.keys().any(|sql| sql.starts_with("INSERT INTO entries")));
        assert!(baseline.keys().any(|sql| sql.starts_with("INSERT INTO entries")));
        for (history, statements) in &samples {
            assert_eq!(statements.len(), baseline.len(), "tools {tools}, history {history}");
            for (sql, work) in statements {
                let first = &baseline[sql];
                assert_eq!(work.calls, first.calls, "tools {tools}, history {history}: {sql}");
                assert!(work.steps <= first.steps + 16, "tools {tools}, history {history}, VM {} -> {}: {sql}", first.steps, work.steps);
                assert!(work.scans <= first.scans + 2, "tools {tools}, history {history}: {sql}");
                assert_eq!(work.sorts, 0, "tools {tools}, history {history}: {sql}");
                assert_eq!(work.automatic, 0, "tools {tools}, history {history}: {sql}");
            }
        }
    }
}

#[test]
fn model_completion_never_updates_the_immutable_request_payload() {
    let fixture=FinalFixture::new();
    fixture.store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER forbid_completed_payload_update BEFORE UPDATE ON document_revisions WHEN OLD.kind='request' BEGIN SELECT RAISE(ABORT,'immutable request payload updated'); END;").unwrap();
    fixture.settle(None).unwrap();
    let completed:Option<u64>=fixture.store.lock().unwrap().query_row("SELECT min(wire_sequence) FROM entries WHERE event_request_id=?1 AND event_kind='model_request_completed' AND event_owner_kind='agent'",[fixture.start.request_id.as_str()],|row|row.get(0)).unwrap();
    assert!(completed.is_some());
}

#[test]
fn required_result_survives_closing_and_reopen_once_at_followup_tail() {
    use rustx_types::message::types::{InboundKind, UserSource};
    for before_close in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("closing.db");
        let id = store().conversation_id().clone();
        let fixture =
            FinalFixture::with_store(SqliteConversationStore::open(id.clone(), &path).unwrap());
        let mut result = draft("required result");
        result.kind = InboundKind::RequiredResult;
        result.source = UserSource::Runtime;
        result.correlation = Some("receiver:1".into());
        let closing = fixture.candidate(None);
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
        let reopened = SqliteConversationStore::open(id, &path).unwrap();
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
    use rustx_types::message::types::{InboundKind, UserSource};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("interrupted.db");
    let id = store().conversation_id().clone();
    let fixture =
        FinalFixture::with_store(SqliteConversationStore::open(id.clone(), &path).unwrap());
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
    let reopened = SqliteConversationStore::open(id, &path).unwrap();
    reopened.reconcile_inbound().unwrap();
    reopened.reconcile_inbound().unwrap();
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
    use rustx_types::message::types::{InboundKind, ProducerTrigger as Trigger, UserSource};
    for (trigger, active_kind) in [
        (Trigger::Actionable, InboundKind::Message),
        (Trigger::Continuation, InboundKind::RequiredResult),
        (Trigger::Information, InboundKind::Inject),
        (Trigger::ScheduledPrompt, InboundKind::QueuedMessage),
    ] {
        for close in [false, true] {
            let store = store();
            let attempt = AttemptId::new("producer-attempt");
            let event = |id: &str, event| envelope(store.conversation_id(), id, Some(attempt.clone()), event);
            store.append_event(event("start",RuntimeEvent::AttemptStarted {attempt_id: attempt.clone()})).unwrap();
            let mut input = draft("producer");
            input.kind = trigger.inbound_kind();
            input.source = UserSource::Runtime;
            input.correlation = Some("result:1".into());
            let accepted = store.accept_inbound(input.clone()).unwrap();
            assert_eq!(accepted.message.kind, active_kind);
            let batch = store.select_pending_batch().unwrap().unwrap();
            assert_eq!(batch.for_step().is_some(), trigger != Trigger::ScheduledPrompt);
            store.stop_admission().unwrap();
            if close {
                store.append_event(event("timeout",RuntimeEvent::AttemptTimedOut {attempt_id: attempt.clone()})).unwrap();
            } else {
                store.reconcile_inbound().unwrap();
            }
            let retried = store.accept_inbound(input).unwrap();
            assert!(retried.retried);
            assert_eq!(retried.message_id, accepted.message_id);
            assert!(store.admission_stopped().unwrap());
            let batch = store.select_pending_batch().unwrap().unwrap();
            assert_eq!(batch.items.len(), 1);
            assert_eq!(batch.items[0].delivery.as_ref().unwrap().trigger, trigger);
            assert_eq!(batch.for_idle().is_some(), trigger != Trigger::Information);
            assert_eq!(retried.message.kind, if trigger == Trigger::Information {
                InboundKind::Inject
            } else {
                InboundKind::QueuedMessage
            });
        }
    }
}
