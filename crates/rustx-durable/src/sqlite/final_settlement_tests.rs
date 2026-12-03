use crate::observation::EnvelopeNativeObservation;
use crate::{CommittedModelTurn, ModelTurnBoundary, ModelTurnSettlement};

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
            pre_tool_hooks: None,
                stop_hooks: None,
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
                    message_id: self.start.message_id.clone(),
                },
            ),
            boundary: Some(ModelTurnBoundary {
                pending_watermark: pending,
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

fn forbid_final_staging(fixture: &FinalFixture) {
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_final_staging BEFORE INSERT ON publication_frames BEGIN SELECT RAISE(FAIL,'final staging must not be retained'); END;",
    ).unwrap();
}

#[test]
fn final_model_settlement_reuses_members_and_keeps_trigger_changed_head_authoritative() {
    for changed in [false, true] {
        let fixture = FinalFixture::new();
        if changed {
            // A real intervening event changes the canonical member head.
            // Custom trigger ordering keeps the native-first isolation path;
            // no earlier typed value may overwrite this changed evidence.
            let counts = crate::observation::AttemptMemberCounts {
                message_count: 9,
                ..Default::default()
            };
            let bytes = observation_members::encode(&counts).unwrap();
            let connection = fixture.store.lock().unwrap();
            connection
                .execute_batch("CREATE TEMP TABLE member_replacement(bytes BLOB NOT NULL)")
                .unwrap();
            connection
                .execute("INSERT INTO member_replacement VALUES(?1)", [bytes])
                .unwrap();
            connection.execute_batch(
                "CREATE TEMP TRIGGER replace_member_head AFTER INSERT ON events WHEN json_extract(NEW.event_json,'$.event.type')='turn_completed' BEGIN UPDATE events SET observation_members=(SELECT bytes FROM member_replacement) WHERE observation_kind='assistant_message_committed'; END;"
            ).unwrap();
        }
        observation_members::take_read_work();
        let committed = fixture.settle(None).unwrap();
        let (decoded, reused) = observation_members::take_read_work();
        if changed {
            assert!(decoded > 0);
            assert_eq!(reused, 0);
        } else {
            assert_eq!((decoded, reused), (0, 1));
        }
        let through = fixture.store.observation_read_cut().unwrap().read.journal;
        let counts = observation_members::members(
            &fixture.store.lock().unwrap(),
            &fixture.start.attempt_id,
            through,
        )
        .unwrap();
        assert_eq!(counts.message_count, if changed { 9 } else { 1 });
        assert_eq!(counts.completed_response, !changed);
        assert_eq!(
            fixture.store.load_canonical().unwrap(),
            vec![fixture.message]
        );
        assert!(committed.provider.observation.is_some());
    }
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
        fixture.store.lock().unwrap().execute_batch(
        "CREATE TABLE final_live_writes(kind TEXT NOT NULL);
         CREATE TRIGGER count_final_live_segments AFTER INSERT ON content_segments WHEN NEW.source_kind='live' BEGIN INSERT INTO final_live_writes VALUES('segment'); END;
         CREATE TRIGGER count_final_live_frontiers AFTER INSERT ON content_frontiers WHEN NEW.source_kind='live' BEGIN INSERT INTO final_live_writes VALUES('frontier'); END;
         CREATE TRIGGER count_final_live_blocks AFTER INSERT ON publication_observation_blocks BEGIN INSERT INTO final_live_writes VALUES('block'); END;",
    ).unwrap();
        fixture.settle(None).unwrap();
        let expected = fixture.message.clone();
        let stream_id = fixture.start.stream_id.clone();
        drop(fixture);
        let reopened = SqliteConversationStore::open_existing(conversation, &path).unwrap();
        assert_eq!(reopened.load_canonical().unwrap(), vec![expected]);
        let connection = reopened.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM final_live_writes", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM publication_frames", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        let terminal = u64::from(terminal_only);
        assert_eq!(connection.query_row("SELECT next_frame_sequence,terminal_sequence,settlement FROM publication_streams WHERE stream_id=?1", [stream_id.as_str()], |row| Ok((row.get::<_, u64>(0)?,row.get::<_, u64>(1)?,row.get::<_, String>(2)?))).unwrap(), (terminal+1,terminal,"canonical".into()));
    }
}

fn final_tool_frames(fixture: &mut FinalFixture) -> Vec<PublicationFrame> {
    let call = ToolCall {
        id: ToolCallId::new("final-call"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({"z":2,"a":"水"}),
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
fn final_model_tool_raw_suffixes_reopen_with_live_or_unindexed_prefix() {
    for (prefix, failed_layout) in [(false, false), (true, false), (true, true)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("final-tool.sqlite");
        let conversation = ConversationId::generate();
        let mut fixture = FinalFixture::with_store(
            SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
        );
        let frames = final_tool_frames(&mut fixture);
        if failed_layout {
            fixture.store.lock().unwrap().execute_batch("CREATE TRIGGER fail_live_layout BEFORE INSERT ON content_frontiers WHEN NEW.source_kind='live' BEGIN SELECT RAISE(FAIL,'missing optional live layout'); END;").unwrap();
        }
        if prefix {
            let receipts = fixture
                .store
                .stage_publication_frames(&fixture.start, &frames[..3])
                .unwrap();
            assert_eq!(
                receipts.iter().any(|receipt| receipt.unavailable),
                failed_layout
            );
            fixture.frames = frames[3..].to_vec();
        } else {
            fixture.frames = frames;
        }
        forbid_final_staging(&fixture);
        let frontier = fixture.store.presentation_frontier().unwrap();
        fixture.store.lock().unwrap().execute_batch("CREATE TRIGGER fail_final_raw BEFORE INSERT ON content_frontiers WHEN NEW.source_kind='canonical' AND NEW.representation='r' BEGIN SELECT RAISE(FAIL,'mandatory raw retention'); END;").unwrap();
        let mut candidate = fixture.candidate(None);
        candidate.boundary = None;
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        {
            let connection = fixture.store.lock().unwrap();
            assert_eq!(
                connection
                    .query_row("SELECT COUNT(*) FROM publication_frames", [], |row| row
                        .get::<_, u64>(0))
                    .unwrap(),
                if prefix { 3 } else { 0 }
            );
            assert_eq!(connection.query_row("SELECT next_frame_sequence,terminal_sequence,settlement FROM publication_streams",[],|row|Ok((row.get::<_,u64>(0)?,row.get::<_,Option<u64>>(1)?,row.get::<_,Option<String>>(2)?))).optional().unwrap(),prefix.then_some((3,None,None)));
            if prefix {
                assert_eq!(
                    connection
                        .query_row("SELECT state FROM publication_proposals", [], |row| row
                            .get::<_, String>(
                            0
                        ))
                        .unwrap(),
                    "started"
                );
            } else {
                assert_eq!(
                    connection
                        .query_row("SELECT COUNT(*) FROM publication_proposals", [], |row| row
                            .get::<_, u64>(
                            0
                        ))
                        .unwrap(),
                    0
                );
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
                .query_row("SELECT COUNT(*) FROM publication_frames", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT state,settlement FROM publication_proposals",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                )
                .unwrap(),
            ("completed".into(), "canonical".into())
        );
    }
}

#[test]
fn final_model_frames_keep_sequence_identity_and_proposal_validation_atomic() {
    for invalid in 0..4 {
        let mut fixture = FinalFixture::new();
        let frontier = fixture.store.presentation_frontier().unwrap();
        match invalid {
            0 => fixture.frames[0].sequence = 1,
            1 => fixture.frames[0].message_id = MessageId::new("foreign"),
            2 => fixture.frames[0].stream_id = PublicationStreamId::new("foreign"),
            _ => {
                fixture.frames[0].payload = PublicationPayload::ProposedToolCallArgumentsSuffix {
                    block_index: ContentBlockIndex::new(0),
                    call_id: ToolCallId::new("orphan"),
                    suffix: "{}".into(),
                }
            }
        }
        assert!(fixture.settle(None).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        let connection = fixture.store.lock().unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT next_frame_sequence,terminal_sequence FROM publication_streams",
                    [],
                    |row| Ok((row.get::<_, u64>(0)?, row.get::<_, Option<u64>>(1)?))
                )
                .optional()
                .unwrap(),
            None
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM publication_proposals", [], |row| row
                    .get::<_, u64>(
                    0
                ))
                .unwrap(),
            0
        );
    }
}

#[test]
fn final_model_tool_owner_mismatch_rolls_back_final_progress() {
    for invalid in 0..3 {
        let mut fixture = FinalFixture::new();
        fixture.frames = final_tool_frames(&mut fixture);
        let MessageBlock::Assistant(message) = &mut fixture.message else {
            unreachable!();
        };
        if invalid == 0 {
            message.content.insert(
                0,
                AssistantContentBlock::Text(rustx_types::message::content::TextBlock {
                    text: "shifted tool".into(),
                }),
            );
        } else {
            let AssistantContentBlock::ToolCall(call) = &mut message.content[0] else {
                unreachable!();
            };
            if invalid == 1 {
                call.id = ToolCallId::new("foreign-call");
            } else {
                call.tool_id = ToolId::new("foreign-tool");
            }
        }
        let frontier = fixture.store.presentation_frontier().unwrap();
        let mut candidate = fixture.candidate(None);
        candidate.boundary = None;
        assert!(fixture.store.settle_model_turn(candidate).is_err());
        assert_eq!(fixture.store.presentation_frontier().unwrap(), frontier);
        assert_eq!(fixture.store.load_canonical().unwrap(), [] as [rustx_types::message::types::MessageBlock; 0]);
        let connection = fixture.store.lock().unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT next_frame_sequence,terminal_sequence,settlement FROM publication_streams",
                    [],
                    |row| Ok((row.get::<_, u64>(0)?, row.get::<_, Option<u64>>(1)?, row.get::<_, Option<String>>(2)?))
                )
                .optional().unwrap(),
            None
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM publication_proposals", [], |row| row
                    .get::<_, u64>(
                    0
                ))
                .unwrap(),
            0
        );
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
                .query_row("SELECT count(*) FROM publication_frames", [], |row| row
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

#[test]
fn independent_final_commit_schema_is_refused_without_rewriting() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("independent-final.sqlite");
    let conversation = ConversationId::generate();
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    store
        .conn
        .lock()
        .unwrap()
        .execute("UPDATE rustx_store SET schema_version=74", [])
        .unwrap();
    drop(store);
    assert!(matches!(
        SqliteConversationStore::open_existing(conversation, &path),
        Err(ConversationStoreError::SchemaVersionMismatch {
            stored: 74,
            expected: crate::sqlite::SQLITE_SCHEMA_VERSION
        })
    ));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT schema_version FROM rustx_store", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        74
    );
}

type FinalReadiness = (Vec<(u64, bool, bool)>, Vec<(u64, bool)>);
fn final_readiness(store: &SqliteConversationStore) -> FinalReadiness {
    let connection = store.lock().unwrap();
    let journal = connection
        .prepare("SELECT e.sequence,NOT EXISTS(SELECT 1 FROM event_observation_readiness r WHERE r.sequence=e.sequence),COALESCE((SELECT hi>=e.sequence FROM event_observation_direct WHERE lo<=e.sequence ORDER BY lo DESC LIMIT 1),0) FROM events e WHERE e.sequence>(SELECT journal FROM observation_readiness_epoch) AND e.observation_readiness_missing=0 ORDER BY e.sequence")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let transcript = connection
        .prepare("SELECT t.position,NOT EXISTS(SELECT 1 FROM transcript_observation_readiness r WHERE r.position=t.position) FROM transcript_entries t WHERE t.position>(SELECT transcript FROM observation_readiness_epoch) AND t.observation_readiness_missing=0 ORDER BY t.position")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    (journal, transcript)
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
            assert_eq!(fixture.store.presentation_frontier().unwrap(), before + 2);
            assert!(shared.pending.is_none());
        } else {
            let Some(ModelTurnObservationBoundary::Completed { turn, attempt }) = boundary else {
                panic!("ordinary final answer must close its turn and attempt");
            };
            assert_eq!(turn.event_kind, "turn_completed");
            assert_eq!(attempt.event_kind, "attempt_completed");
            assert_eq!(fixture.store.presentation_frontier().unwrap(), before + 4);
        }
        assert!(
            final_readiness(&fixture.store)
                .0
                .iter()
                .all(|(_, _, direct)| !direct)
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)] // Validate one atomic family across original and displaced canonical heads.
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
            release.transcript_count
        ),
        (1, 13, 13, 13)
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
    fixture.store.mark_native_observation_ready(&shared).unwrap();
    let state = final_readiness(&fixture.store);
    let last = shared.journal_range.unwrap().1;
    assert!(
        state
            .0
            .iter()
            .filter(|(sequence, _, _)| *sequence >= result.provider.sequence && *sequence <= last)
            .all(|(_, ready, direct)| *ready && *direct)
    );
    assert!(fixture.store.message_transcript_cursor(&remaining.message_id).unwrap().is_none());
    assert!(state.1.iter().all(|(_, ready)| *ready));
}

#[test]
fn final_model_missing_or_corrupt_family_witness_never_restores_partial_receipts() {
    for member in 1..=4 {
        for bytes in ["NULL", "x'7b'"] {
            let fixture = FinalFixture::new();
            let before = fixture.store.presentation_frontier().unwrap();
            let sequence = before + member;
            fixture.store.lock().unwrap().execute_batch(&format!(
                "CREATE TRIGGER damage_final_witness AFTER UPDATE OF observation_witness ON events WHEN NEW.sequence={sequence} AND NEW.observation_witness IS NOT NULL BEGIN UPDATE events SET observation_witness={bytes} WHERE sequence=NEW.sequence; END;"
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
            let state = final_readiness(&fixture.store);
            assert!(state.0.iter().all(|(_, _, direct)| !direct));
            assert!(state.1.iter().all(|(_, ready)| !ready));
        }
    }
}

#[test]
fn final_model_missing_pending_receipt_marks_the_entire_adoption_family_unavailable() {
    let fixture = FinalFixture::new();
    fixture.store.accept_inbound(draft("selected")).unwrap();
    let selected = fixture.store.select_pending_batch().unwrap().unwrap();
    let remaining = fixture
        .store
        .accept_inbound(draft("retained pending"))
        .unwrap();
    fixture.store.lock().unwrap().execute_batch(
        "CREATE TRIGGER damage_final_pending AFTER UPDATE OF observation_witness ON events WHEN json_extract(NEW.event_json,'$.event.type')='inbound_turn_adopted' BEGIN UPDATE pending_inbound SET observation_header=x'7b'; END;"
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
    let pending = fixture.store.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message_id, remaining.message_id);
    assert_eq!(fixture.store.load_canonical().unwrap().len(), 2);
    let state = final_readiness(&fixture.store);
    assert!(state.0.iter().all(|(_, _, direct)| !direct));
    assert!(state.1.iter().all(|(_, ready)| !ready));
}

#[test]
#[allow(clippy::too_many_lines)] // Keep shared TEMP release, rollback, and independent restart baseline in one scenario.
fn final_model_family_release_is_one_transaction_and_failure_rolls_back_every_flag() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("final-family-release.sqlite");
    let conversation = ConversationId::generate();
    let fixture = FinalFixture::with_store(
        SqliteConversationStore::open(conversation.clone(), &path).unwrap(),
    );
    // Runtime presentation handles share their writer's TEMP publication epoch.
    let reader = Arc::new(SqliteConversationStore::from_connection_owner(
        conversation.clone(),
        fixture.store.conn.clone(),
    ));
    let presentation = fixture.store.presentation_reader();
    let result = fixture.settle(None).unwrap();
    let shared = assert_final_shared_family(&result);
    let original = final_readiness(&reader);
    let (first, last) = shared.journal_range.unwrap();
    assert_eq!(
        presentation
            .observation_ready_frontier(first - 1, last)
            .unwrap(),
        first - 1
    );
    // An independently opened owner starts from all committed native history,
    // without inheriting this runtime's direct-delivery claims or TEMP rows.
    let independent =
        Arc::new(SqliteConversationStore::open_existing(conversation, &path).unwrap());
    let independent_baseline = final_readiness(&independent);
    assert_eq!(independent_baseline, (Vec::new(), Vec::new()));
    assert_eq!(
        independent
            .observation_ready_frontier(first - 1, last)
            .unwrap(),
        last
    );
    assert!(
        !independent
            .observation_event_witness(last, last)
            .unwrap()
            .unwrap()
            .native_direct
    );
    fixture.store.lock().unwrap().execute_batch(&format!(
        "CREATE TEMP TRIGGER refuse_final_release BEFORE INSERT ON event_observation_direct WHEN NEW.hi={last} BEGIN SELECT RAISE(FAIL,'refuse final family release'); END;"
    )).unwrap();
    assert!(fixture.store.mark_native_observation_ready(&shared).is_err());
    assert_eq!(final_readiness(&reader), original);
    assert_eq!(final_readiness(&fixture.store), original);
    assert_eq!(
        presentation
            .observation_ready_frontier(first - 1, last)
            .unwrap(),
        first - 1
    );
    assert_eq!(final_readiness(&independent), independent_baseline);
    assert_eq!(
        fixture.store.load_canonical().unwrap(),
        vec![fixture.message.clone()]
    );
    fixture
        .store
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER refuse_final_release")
        .unwrap();
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    fixture
        .store
        .lock()
        .unwrap()
        .commit_hook(Some({
            let independent = independent.clone();
            let snapshots = snapshots.clone();
            move || {
                // The shared owner is held by this COMMIT; inspect a separate
                // connection here instead of recursively locking the writer.
                snapshots
                    .lock()
                    .unwrap()
                    .push(final_readiness(&independent));
                false
            }
        }))
        .unwrap();
    fixture.store.mark_native_observation_ready(&shared).unwrap();
    fixture
        .store
        .lock()
        .unwrap()
        .commit_hook(None::<fn() -> bool>)
        .unwrap();
    assert_eq!(
        *snapshots.lock().unwrap(),
        vec![independent_baseline.clone()],
        "one TEMP release COMMIT; independent owner keeps its committed baseline"
    );
    let released = final_readiness(&reader);
    assert_eq!(
        &released.0[..usize::try_from(first - 1).unwrap()],
        &original.0[..usize::try_from(first - 1).unwrap()]
    );
    assert!(
        released
            .0
            .iter()
            .filter(|(sequence, _, _)| *sequence >= first && *sequence <= last)
            .all(|(_, ready, direct)| *ready && *direct)
    );
    assert!(released.1.iter().all(|(_, ready)| *ready));
    assert_eq!(
        presentation
            .observation_ready_frontier(first - 1, last)
            .unwrap(),
        last
    );
    for sequence in first..=last {
        assert!(
            presentation
                .observation_event_witness(sequence, last)
                .unwrap()
                .unwrap()
                .native_direct
        );
    }
    assert_eq!(final_readiness(&independent), independent_baseline);
    assert!(
        !independent
            .observation_event_witness(last, last)
            .unwrap()
            .unwrap()
            .native_direct
    );
    assert_eq!(
        fixture
            .store
            .observation_ready_frontier(first - 1, last)
            .unwrap(),
        last
    );
    let changes = fixture.store.lock().unwrap().total_changes();
    fixture.store.mark_native_observation_ready(&shared).unwrap();
    assert_eq!(fixture.store.lock().unwrap().total_changes(), changes);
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
                "SELECT octet_length(configuration_json) FROM request_configurations",
                [],
                |row| row.get(0),
            )
            .unwrap();
        native_request::CONFIGURATION_DECODES.with(|work| work.set(0));
        native_request::CONFIGURATION_READ_WORK.with(|work| work.set((0, 0)));
        native_request::CONFIGURATION_BYTE_PROBES.with(|work| work.set(0));
        fixture.settle(None).unwrap();
        assert_eq!(
            native_request::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            1
        );
        assert_eq!(
            native_request::CONFIGURATION_READ_WORK.with(std::cell::Cell::get),
            (1, bytes)
        );
        // Fresh first-write admission adds a validation, but all subsequent
        // native boundaries compare the live SQLite bytes instead of decoding.
        assert_eq!(
            native_request::CONFIGURATION_BYTE_PROBES.with(std::cell::Cell::get),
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
            let (configuration_digest, configuration, metadata, manifest): (String, String, String, String) = connection.query_row(
                "SELECT c.digest,c.configuration_json,p.snapshot_json,r.manifest_digest FROM request_snapshots r JOIN request_snapshot_payloads p USING(started_sequence) JOIN request_configurations c ON c.digest=json_extract(p.snapshot_json,'$.configuration_digest') WHERE started_sequence=(SELECT start_sequence FROM request_owners WHERE request_id=?1)",
                [fixture.start.request_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).unwrap();
            let invalid =
                r#"{"effective_system_prompt":false,"system_sections":[],"tool_definitions":[]}"#;
            let mut hash = Sha256::new();
            hash.update(b"rustx-native-request-configuration-v1\0");
            hash.update(invalid.as_bytes());
            let digest = if coherent {
                format!("{:x}", hash.finalize())
            } else {
                configuration_digest.clone()
            };
            let mut changed: serde_json::Value = serde_json::from_str(&metadata).unwrap();
            changed["configuration_digest"] = serde_json::json!(digest);
            let changed = serde_json::to_string(&changed).unwrap();
            let root = read_stored_snapshot_root(&connection, &fixture.start.request_id).unwrap();
            let changed_manifest = stored_snapshot_digest(&changed, root);
            connection.execute_batch(
                "CREATE TABLE invalid_configuration_trigger(digest TEXT,payload TEXT,metadata TEXT,manifest TEXT);
                 CREATE TRIGGER invalidate_final_configuration AFTER INSERT ON events WHEN json_extract(NEW.event_json,'$.event.type')='model_request_completed' BEGIN
                   UPDATE request_configurations SET digest=(SELECT digest FROM invalid_configuration_trigger),configuration_json=(SELECT payload FROM invalid_configuration_trigger);
                   UPDATE request_snapshot_payloads SET snapshot_json=(SELECT metadata FROM invalid_configuration_trigger);
                   UPDATE request_snapshots SET manifest_digest=(SELECT manifest FROM invalid_configuration_trigger);
                 END;",
            ).unwrap();
            connection
                .execute(
                    "INSERT INTO invalid_configuration_trigger VALUES(?1,?2,?3,?4)",
                    params![digest, invalid, changed, changed_manifest],
                )
                .unwrap();
            (configuration_digest, configuration, metadata, manifest)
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
                "SELECT c.digest,c.configuration_json,p.snapshot_json,r.manifest_digest FROM request_snapshots r JOIN request_snapshot_payloads p USING(started_sequence) JOIN request_configurations c ON c.digest=json_extract(p.snapshot_json,'$.configuration_digest') WHERE started_sequence=(SELECT start_sequence FROM request_owners WHERE request_id=?1)",
                [fixture.start.request_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).unwrap();
            assert_eq!(current, original_cells);
            assert_eq!(
                connection
                    .query_row("SELECT COUNT(*) FROM publication_streams", [], |row| row
                        .get::<_, u64>(0))
                    .unwrap(),
                0
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT completed_sequence FROM request_snapshots WHERE started_sequence=(SELECT start_sequence FROM request_owners WHERE request_id=?1)",
                        [fixture.start.request_id.as_str()],
                        |row| row.get::<_, Option<u64>>(0)
                    )
                    .unwrap(),
                None
            );
            assert_eq!(connection.query_row("SELECT COUNT(*) FROM events WHERE event_kind='model_request_completed'", [], |row| row.get::<_,u64>(0)).unwrap(), 0);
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
        let events = if tool { 2 } else { 4 };
        assert_eq!(*writes.lock().unwrap(), (events, 0));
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
    fixture.store.lock().unwrap().execute_batch("ALTER TABLE content_frontiers ADD COLUMN reject_raw INTEGER GENERATED ALWAYS AS (source_kind='canonical' AND representation='r') VIRTUAL CHECK(reject_raw=0);").unwrap();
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
    let leaked: (u64,u64,u64) = connection.query_row("SELECT (SELECT count(*) FROM publication_streams),(SELECT count(*) FROM content_segments WHERE source_kind='canonical'),(SELECT count(*) FROM events WHERE sequence>3)", [], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(leaked, (0, 0, 0));
    connection
        .execute_batch("ALTER TABLE content_frontiers DROP COLUMN reject_raw;")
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
    fixture.store.lock().unwrap().execute_batch("ALTER TABLE events ADD COLUMN reject_canonical_execution INTEGER CHECK(observation_kind!='assistant_message_committed' OR observation_execution IS NULL);").unwrap();
    event_insert::take_work();
    let mut candidate = fixture.candidate(None);
    candidate.boundary = None;
    let result = fixture.store.settle_model_turn(candidate).unwrap();
    assert_eq!(event_insert::take_work(), (1, 1));
    let connection = fixture.store.lock().unwrap();
    let raw = content::canonical_raw_arguments(&connection, std::slice::from_ref(&fixture.message))
        .unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].bytes, "{ \"z\": 2, \"a\": \"水\" }".as_bytes());
    let (execution, trace, unavailable):(bool,bool,bool)=connection.query_row("SELECT observation_execution IS NULL,observation_trace_fact IS NOT NULL,observation_unavailable FROM events WHERE sequence=?1",[result.canonical.sequence],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!((execution, trace, unavailable), (true, true, true));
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
    let mut result = Vec::new();
    for sql in [
        "SELECT header_json,ledger_position,position,journal_position FROM transcript_entries WHERE reference_kind='message' ORDER BY ledger_position",
        "SELECT header_json,ledger_position,block_index,NULL FROM observation_block_headers ORDER BY ledger_position,block_index",
    ] {
        let mut statement = connection.prepare(sql).unwrap();
        result.extend(
            statement
                .query_map([], |row| {
                    (0..4)
                        .map(|column| row.get(column))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
        );
    }
    result
}

#[test]
#[allow(clippy::too_many_lines)] // One exact-output/work oracle across finite and unretained native bodies.
fn publication_header_reuses_one_body_capture_and_only_rebinds_changed_tool_blocks() {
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
        let writes = Arc::new(Mutex::new((0_u64, 0_u64)));
        let observed = Arc::clone(&writes);
        fixture
            .store
            .lock()
            .unwrap()
            .preupdate_hook(Some(
                move |_: rusqlite::hooks::Action,
                      db: &str,
                      table: &str,
                      change: &rusqlite::hooks::PreUpdateCase| {
                    if db == "main" && table == "observation_block_headers" {
                        let mut count = observed.lock().unwrap();
                        match change {
                            rusqlite::hooks::PreUpdateCase::Insert(_) => count.0 += 1,
                            rusqlite::hooks::PreUpdateCase::Update { .. } => count.1 += 1,
                            _ => {}
                        }
                    }
                },
            ))
            .unwrap();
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
        let retained = kind != "unretained_tool";
        assert_eq!(
            observation::take_publication_capture_work(),
            if retained { (1, 1, 1) } else { (2, 2, 0) },
            "{kind}"
        );
        assert_eq!(*writes.lock().unwrap(), (1, u64::from(tool)), "{kind}");
        let actual = publication_display_rows(&fixture.store);
        {
            // Independent original complete capture at the actual final T/raw
            // coordinates must produce the same byte-level stored descriptors.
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
#[allow(clippy::too_many_lines)] // Compare every independently failed optional stage with native-first ordering.
fn publication_header_keeps_shared_failure_repair_and_custom_trigger_order() {
    for fault in [
        "header_before_t",
        "content",
        "header_after_t",
        "tool_after_raw",
        "trigger",
    ] {
        let mut prepared = FinalFixture::new();
        let mut original = FinalFixture::new();
        if fault == "tool_after_raw" {
            prepared.frames = final_tool_frames(&mut prepared);
            original.frames = final_tool_frames(&mut original);
        }
        for fixture in [&prepared, &original] {
            let sql = match fault {
                "header_before_t" => {
                    "ALTER TABLE transcript_entries ADD COLUMN reject_early INTEGER CHECK(reference_kind!='message' OR json_extract(header_json,'$.transcript_cursor') IS NOT NULL)"
                }
                "content" => {
                    "ALTER TABLE content_frontiers ADD COLUMN reject_metadata INTEGER GENERATED ALWAYS AS (source_kind='cm') VIRTUAL CHECK(reject_metadata=0)"
                }
                "header_after_t" => {
                    "ALTER TABLE transcript_entries ADD COLUMN reject_late INTEGER CHECK(reference_kind!='message' OR json_extract(header_json,'$.transcript_cursor') IS NULL)"
                }
                "tool_after_raw" => {
                    "ALTER TABLE observation_block_headers ADD COLUMN reject_raw INTEGER CHECK(instr(CAST(header_json AS TEXT),'raw_json_utf8')=0)"
                }
                _ => {
                    "CREATE TEMP TRIGGER observe_publication_header AFTER INSERT ON transcript_entries BEGIN SELECT NEW.reference_id; END"
                }
            };
            fixture.store.lock().unwrap().execute_batch(sql).unwrap();
        }
        original.store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER original_display_order AFTER INSERT ON message_ledger BEGIN SELECT NEW.position; END").unwrap();
        observation::take_publication_capture_work();
        let settle = |fixture: &FinalFixture| {
            let mut candidate = fixture.candidate(None);
            if fault == "tool_after_raw" {
                candidate.boundary = None;
            }
            fixture.store.settle_model_turn(candidate).unwrap()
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
        for table in ["content_segments", "content_frontiers"] {
            let count = |fixture: &FinalFixture| {
                fixture
                    .store
                    .lock()
                    .unwrap()
                    .query_row(
                        &format!(
                            "SELECT count(*) FROM {table} WHERE source_kind IN ('canonical','cb','cm')"
                        ),
                        [],
                        |row| row.get::<_, u64>(0),
                    )
                    .unwrap()
            };
            assert_eq!(count(&prepared), count(&original), "{fault}: {table}");
        }
        if fault == "header_after_t" || fault == "tool_after_raw" {
            // A real final CHECK rejection is one optional attempt; reuse does
            // not add a second complete capture or change the failure domain.
            assert_eq!(work, (1, 1, 0), "{fault}");
        } else {
            assert_eq!(work.2, 0, "{fault}");
            assert_eq!(work.0, if fault == "content" { 1 } else { 2 }, "{fault}");
        }
        if fault == "header_before_t" || fault == "content" {
            let connection = prepared.store.lock().unwrap();
            assert!(
                observation::message(&connection, prepared.message.id())
                    .unwrap()
                    .unwrap()
                    .transcript_cursor
                    .is_some()
            );
            assert_eq!(connection.query_row("SELECT count(*) FROM content_frontiers WHERE source_kind IN ('canonical','cb','cm')",[],|row|row.get::<_,u64>(0)).unwrap(),0);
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
        assert!(baseline.len() > 100);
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
    fixture.store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER forbid_completed_payload_update BEFORE UPDATE ON request_snapshot_payloads BEGIN SELECT RAISE(ABORT,'immutable request payload updated'); END;").unwrap();
    fixture.settle(None).unwrap();
    let completed:Option<u64>=fixture.store.lock().unwrap().query_row("SELECT completed_sequence FROM request_snapshots WHERE started_sequence=(SELECT start_sequence FROM request_owners WHERE request_id=?1)",[fixture.start.request_id.as_str()],|row|row.get(0)).unwrap();
    assert!(completed.is_some());
}
