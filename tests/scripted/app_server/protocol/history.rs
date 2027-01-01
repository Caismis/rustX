#![allow(clippy::large_futures)]
use super::*;
#[path = "hook_lineage.rs"]
mod hook_lineage;

async fn read_entries_during_inbox_edit(
    fixture: &Fixture,
    connection: &AppServerConnection,
    detail: &crate::session_view::checkpoint::CheckpointPage,
    messages: &crate::session_view::checkpoint::CheckpointPage,
    reference: &rustx_observation::content::ContentRef,
    request: &[u8],
    text: &str,
) {
    use base64::Engine as _;
    use rustx_session::{InboundDraft, PendingInboundRef, PendingMutationOutcome};
    use rustx_transcript::message::types::{InboundKind, UserSource};

    let session_id = &fixture.sessions[0].id;
    let runtime = fixture.manager.configuration_runtime(session_id).unwrap();
    let store = runtime.store();
    let queued = store
        .accept_inbound(InboundDraft {
            message_id: None,
            source: UserSource::Human,
            kind: InboundKind::QueuedMessage,
            content: input("queued"),
            timestamp: chrono::Utc::now(),
            correlation: None,
        })
        .unwrap();
    let cut = detail
        .read_cut
        .source_cut
        .as_ref()
        .unwrap()
        .read
        .entry_cut();
    let reads = [
        Method::SessionHistoryPage {
            session_id: session_id.clone(),
            node_id: None,
            cut: cut.clone(),
            domain: "messages".into(),
            offset: 0,
            limit: 32,
        },
        Method::SessionHistoryValueRead {
            session_id: session_id.clone(),
            node_id: None,
            cut: cut.clone(),
            domain: detail.domain.clone(),
            item_offset: 0,
            path: vec![],
            offset: 8192,
            max_bytes: 8192,
        },
        Method::SessionHistoryContentRead {
            session_id: session_id.clone(),
            node_id: None,
            cut: cut.clone(),
            content_ref: reference.clone(),
            offset: 8192,
            max_bytes: 8192,
        },
    ];
    let controller = fixture.manager.session_controller();
    let mut parked = Vec::new();
    let mut release = Vec::new();
    for (index, call) in reads.into_iter().enumerate() {
        let gate = std::sync::Arc::new(crate::runtime::driver::Gate::default());
        controller.install_trace_observation_read_gate(gate.clone());
        release.push(gate.arm_scoped());
        let mut worker = Box::pin(connection.handle_request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(46_710 + i64::try_from(index).unwrap()),
            call,
        }));
        tokio::select! {
            () = gate.wait_entered_async() => parked.push(worker),
            response = &mut worker => panic!("entry read skipped store gate: {response:?}"),
        }
    }
    let before = store.observation_read_cut().unwrap();
    let PendingMutationOutcome::Applied { read_cut, .. } = store
        .edit_pending(
            &PendingInboundRef {
                sequence: queued.sequence,
                revision: 0,
            },
            "edited",
        )
        .unwrap()
    else {
        panic!("queued edit")
    };
    assert!(read_cut.mutation_revision > before.read.mutation_revision);
    assert!(matches!(
        store.pending_header_page(
            &before.read,
            rustx_session::observation::PendingPosition::AfterSequence(0),
            8
        ),
        Err(rustx_session::StoreError::ObservationCutExpired)
    ));
    drop(release);
    let mut results = Vec::new();
    let mut errors = Vec::new();
    for worker in parked {
        match worker.await {
            Response::Success(response) => results.push(response.result),
            Response::Failure(failure) => errors.push((failure.id, failure.error.data)),
        }
    }
    assert!(
        errors.is_empty(),
        "entry RPC failures after inbox edit: {errors:?}"
    );
    assert!(matches!(
        store
            .remove_pending(&PendingInboundRef {
                sequence: queued.sequence,
                revision: 1,
            })
            .unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    let [
        MethodResult::CheckpointPage { page },
        MethodResult::CheckpointValueChunk { chunk: value },
        MethodResult::ContentChunk { chunk: content },
    ] = results.as_slice()
    else {
        panic!("entry responses")
    };
    assert_eq!(
        page.read_cut.source_cut.as_ref().unwrap().read.entry_cut(),
        cut
    );
    assert_eq!(page, messages);
    let base64 = base64::engine::general_purpose::STANDARD;
    assert_eq!(
        base64.decode(&value.bytes_base64).unwrap(),
        &request[8192..16384]
    );
    assert_eq!(
        base64.decode(&content.data_base64).unwrap(),
        &text.as_bytes()[8192..16384]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t08_t11_t15_cold_trace_pages_read_exact_deferred_request_and_fence_foreign_cut() {
    bounded(async {
        use base64::Engine as _;
        let fixture = Fixture::new().await;
        let identity = fixture
            .manager
            .load(&fixture.sessions[0].id, None)
            .await
            .unwrap();
        let runtime = identity.inspect_runtime().unwrap();
        let text = format!("{} NeedleAfterPreview", "é\\\"\n".repeat(8_000));
        runtime.submit_inbound(input(&text)).await.unwrap();
        fixture.gates[0].wait_entered().await;
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let session_id = fixture.sessions[0].id.clone();
        let MethodResult::SessionTraceHistory { page: found, .. } = call(
            &connection,
            46_700,
            Method::SessionTraceSearch {
                session_id: session_id.clone(),
                node_id: None,
                query: "NEEDLEafterpreview".into(),
                before: None,
                limit: 8,
            },
        )
        .await
        else {
            panic!("Trace search page");
        };
        assert_eq!(found.records.len(), 1);
        assert_eq!(
            found.records[0].kind,
            crate::observation::trace::TraceKind::User
        );
        assert!(
            !found.records[0]
                .preview
                .as_ref()
                .unwrap()
                .text
                .contains("NeedleAfterPreview")
        );
        let MethodResult::SessionTraceHistory { page, .. } = call(
            &connection,
            46_701,
            Method::SessionTraceHistory {
                session_id: session_id.clone(),
                node_id: None,
                before: None,
                limit: 32,
            },
        )
        .await
        else {
            panic!("native trace summaries");
        };
        let record = page
            .records
            .iter()
            .find(|record| record.kind == crate::observation::trace::TraceKind::Request)
            .unwrap();
        let MethodResult::SessionTraceHistoryDetail {
            page,
            conversation_id,
        } = call(
            &connection,
            46_702,
            Method::SessionTraceHistoryDetail {
                session_id: session_id.clone(),
                node_id: None,
                record_id: record.id.clone(),
            },
        )
        .await
        else {
            panic!("bounded cold native detail");
        };
        assert_eq!(conversation_id, fixture.sessions[0].active_conversation_id);
        assert_eq!(page.total, 1);
        assert!(page.items[0].deferred || !page.items[0].content.is_empty());
        assert!(
            serde_json::to_string(&MethodResult::DomainPage { page: page.clone() })
                .unwrap()
                .len()
                < 786_432
        );
        let mut bytes = Vec::new();
        let mut offset = 0;
        let mut chunks = 0;
        loop {
            let MethodResult::CheckpointValueChunk { chunk } = call(
                &connection,
                46_703,
                Method::SessionTraceValueRead {
                    session_id: session_id.clone(),
                    node_id: None,
                    cut: page.read_cut.clone(),
                    domain: page.domain.clone(),
                    item_offset: 0,
                    path: vec![],
                    offset,
                    max_bytes: 8192,
                },
            )
            .await
            else {
                panic!("bounded cold native value");
            };
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap();
            assert!(!decoded.is_empty() && decoded.len() <= 8192);
            bytes.extend(decoded);
            chunks += 1;
            match chunk.next_offset {
                Some(next) => {
                    assert!(next > offset);
                    offset = next;
                }
                None => break,
            }
        }
        assert!(
            chunks > 1,
            "deferred native request requires advancing reads"
        );
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let messages = value["request"]["messages"].as_array().unwrap();
        let ordinal = messages
            .iter()
            .position(|message| message["role"] == "user")
            .unwrap();
        assert_eq!(messages[ordinal]["blocks"][0]["text"]["text"], text);
        let domain = format!("{}.request.messages", page.domain);
        assert!(
            page.collections
                .iter()
                .any(|frontier| frontier.domain == domain)
        );
        let MethodResult::CheckpointPage { page: input } = call(
            &connection,
            46_709,
            Method::SessionTracePage {
                session_id: session_id.clone(),
                node_id: None,
                cut: page.read_cut.clone(),
                domain,
                offset: ordinal as u64,
                limit: 1,
            },
        )
        .await
        else {
            panic!("cold request message descriptor")
        };
        assert_eq!(input.items.len(), 1);
        let reference = input.items[0]
            .content
            .iter()
            .map(|binding| binding.content_ref.as_ref())
            .find(|reference| {
                reference.representation
                    == rustx_observation::content::ContentRepresentation::Utf8Text
                    && reference.readable_end == text.len() as u64
            })
            .expect("frozen canonical input content descriptor")
            .clone();
        let mut content = Vec::new();
        let mut offset = 0;
        loop {
            let MethodResult::ContentChunk { chunk } = call(
                &connection,
                46_705,
                Method::SessionTraceContentRead {
                    session_id: session_id.clone(),
                    node_id: None,
                    cut: page.read_cut.clone(),
                    content_ref: reference.clone(),
                    offset,
                    max_bytes: 8192,
                },
            )
            .await
            else {
                panic!("cold canonical source chunk");
            };
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap();
            assert!(!decoded.is_empty() && decoded.len() <= 8192);
            content.extend(decoded);
            match chunk.next_offset {
                Some(next) => {
                    assert!(next > offset);
                    offset = next;
                }
                None => break,
            }
        }
        assert_eq!(String::from_utf8(content).unwrap(), text);
        let source_cut = page.read_cut.source_cut.as_ref().unwrap().read.entry_cut();
        let MethodResult::CheckpointPage { page: messages } = call(
            &connection,
            46_706,
            Method::SessionHistoryPage {
                session_id: session_id.clone(),
                node_id: None,
                cut: source_cut.clone(),
                domain: "messages".into(),
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("cold canonical descriptors")
        };
        assert_eq!(
            messages
                .read_cut
                .source_cut
                .as_ref()
                .unwrap()
                .read
                .entry_cut(),
            source_cut
        );
        assert!(messages.items.len() <= 32);
        let item = messages.items.first().expect("adopted user message header");
        let MethodResult::CheckpointPage { page: blocks } = call(
            &connection,
            46_707,
            Method::SessionHistoryPage {
                session_id: session_id.clone(),
                node_id: None,
                cut: source_cut.clone(),
                domain: format!("messages.{}.blocks", item.identity),
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("cold canonical block descriptors")
        };
        assert_eq!(blocks.total, 1);
        assert!(
            blocks
                .items
                .iter()
                .flat_map(|item| &item.content)
                .any(|binding| binding.content_ref.as_ref() == &reference)
        );
        read_entries_during_inbox_edit(
            &fixture,
            &connection,
            &page,
            &messages,
            &reference,
            &bytes,
            &text,
        )
        .await;
        let mut foreign_source = source_cut;
        foreign_source.conversation_id = fixture.sessions[1].active_conversation_id.clone();
        assert!(matches!(
            connection
                .handle_request(Request {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(46_708),
                    call: Method::SessionHistoryPage {
                        session_id: session_id.clone(),
                        node_id: None,
                        cut: foreign_source,
                        domain: "messages".into(),
                        offset: 0,
                        limit: 32
                    }
                })
                .await,
            Response::Failure(_)
        ));
        let mut foreign = page.read_cut;
        foreign.conversation_id = fixture.sessions[1].active_conversation_id.clone();
        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(46_704),
                call: Method::SessionTraceValueRead {
                    session_id,
                    node_id: None,
                    cut: foreign,
                    domain: page.domain,
                    item_offset: 0,
                    path: vec![],
                    offset: 0,
                    max_bytes: 65_536,
                },
            })
            .await;
        assert!(matches!(
            response,
            Response::Failure(Failure {
                error: RpcError {
                    data: Some(ErrorData::ReadCutExpired),
                    ..
                },
                ..
            })
        ));
        fixture.gates[0].release();
        connection.close();
        fixture.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_session_operations_never_compose_a_runtime() {
    bounded(async {
        use crate::app_server::session_deletion::SessionDeletionResult as Deletion;
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let settings = crate::local_runtime::session::SessionPersistentState::from_input(
            &crate::local_runtime::configuration::SessionConfigInput::new(f.workspaces[0].clone()),
        );
        let MethodResult::SessionTransition { session, .. } = call(
            &connection,
            100,
            Method::SessionCreate {
                input_references: None,
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
                settings,
            },
        )
        .await
        else {
            panic!("create");
        };
        let id = session.id;
        let MethodResult::Sessions { sessions, .. } = call(
            &connection,
            110,
            Method::SessionList {
                query: None,
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("list");
        };
        assert_eq!(
            sessions.iter().find(|row| row.id == id).unwrap().cwd,
            f.workspaces[0]
        );
        let residency_before = f.manager.diagnostics();
        let MethodResult::SessionSummary { summary } = call(
            &connection,
            111,
            Method::SessionSummary {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!("exact summary")
        };
        assert_eq!(&summary, sessions.iter().find(|row| row.id == id).unwrap());
        assert_eq!(f.manager.diagnostics(), residency_before);
        assert_eq!(connection.attachment_counts(), (0, 0));
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        let MethodResult::Session {
            session: unchanged, ..
        } = call(
            &connection,
            112,
            Method::SessionRead {
                session_id: id.clone(),
                browse: false,
            },
        )
        .await
        else {
            panic!("read")
        };
        assert_eq!(unchanged.active_node, summary.active_node);
        assert_eq!(unchanged.updated_at, summary.updated_at);
        let missing = crate::local_runtime::session::SessionId::new(
            "ses_00000000-0000-7000-8000-000000000099",
        );
        let absent = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(113),
                call: Method::SessionSummary {
                    session_id: missing.clone(),
                },
            })
            .await;
        assert!(matches!(absent, Response::Failure(Failure {
            error: RpcError { data: Some(ErrorData::UnknownSession { session_id }), .. }, ..
        }) if session_id == missing));
        assert_eq!(f.manager.diagnostics(), residency_before);
        let MethodResult::Session { session, .. } = call(
            &connection,
            101,
            Method::SessionName {
                session_id: id.clone(),
                name: "durable only".into(),
            },
        )
        .await
        else {
            panic!("name");
        };
        assert_eq!(session.name.as_deref(), Some("durable only"));
        let MethodResult::Settings { projection } = call(
            &connection,
            102,
            Method::SettingsRead {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!("settings");
        };
        let settings = projection.inline.unwrap();
        assert!(
            settings.model.is_some(),
            "Session creation resolves its model"
        );
        let MethodResult::Tree { nodes, .. } = call(
            &connection,
            105,
            Method::SessionTree {
                session_id: id.clone(),
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("tree");
        };
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            f.manager
                .probe(&session.active_conversation_id)
                .compositions
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        let MethodResult::Deletion {
            result: Deletion::Preview { preview },
        } = call(
            &connection,
            106,
            Method::SessionDeletePreview {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!("preview");
        };
        assert!(matches!(
            call(
                &connection,
                107,
                Method::SessionDelete {
                    session_id: id.clone(),
                    expected_target_revision: preview.target_revision
                }
            )
            .await,
            MethodResult::Deletion {
                result: Deletion::Deleted { .. }
            }
        ));
        let absent = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(108),
                call: Method::SessionRead {
                    session_id: id,
                    browse: false,
                },
            })
            .await;
        assert!(matches!(
            absent,
            Response::Failure(Failure {
                error: RpcError {
                    data: Some(ErrorData::UnknownSession { .. }),
                    ..
                },
                ..
            })
        ));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trace_reads_are_read_only_and_reconnect_repairs_the_same_native_facts() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        call(
            &connection,
            900,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: (input("request-A"))
                    .into_iter()
                    .map(|block| match block {
                        rustx_transcript::message::types::UserContentBlock::Text(text) => {
                            crate::app_server::protocol::UserInputBlock::Text(text)
                        }
                        _ => panic!("client fixtures must use text or issued receipts"),
                    })
                    .collect(),
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        let native = f.manager.configuration_host(&target.session_id).unwrap();
        native.inner.park_projection_worker();
        let before = call(
            &connection,
            901,
            Method::SessionCheckpoint {
                trace_records: vec![],
                target: target.clone(),
            },
        )
        .await;
        let read = call(
            &connection,
            902,
            Method::Trace {
                records: Vec::new(),
                target: target.clone(),
                before: None,
                limit: 32,
            },
        )
        .await;
        let MethodResult::Trace { page, .. } = read else {
            panic!("Trace page");
        };
        assert!(
            page.records
                .iter()
                .any(|entry| entry.kind == crate::observation::trace::TraceKind::Request)
        );
        assert!(matches!(
            rejected(
                &connection,
                Method::Trace {
                    records: Vec::new(),
                    target: target.clone(),
                    before: None,
                    limit: 0
                }
            )
            .await,
            ErrorData::InvalidParams
        ));
        let after = call(
            &connection,
            903,
            Method::SessionCheckpoint {
                trace_records: vec![],
                target: target.clone(),
            },
        )
        .await;
        let (
            MethodResult::Checkpoint {
                checkpoint: checkpoint_5,
            },
            MethodResult::Checkpoint {
                checkpoint: checkpoint_6,
            },
        ) = (&before, &after)
        else {
            panic!("snapshots");
        };
        let before_view = &checkpoint_5.snapshot;
        let before_cursor = &checkpoint_5.cursor;
        let after_view = &checkpoint_6.snapshot;
        let after_cursor = &checkpoint_6.cursor;
        assert_eq!(
            before_view, after_view,
            "Trace reads change no Session or Trace field"
        );
        assert_eq!(before_cursor, after_cursor, "Trace reads publish no cursor");
        connection.close();
        let repaired = AppServerConnection::new(f.host.clone());
        initialize(&repaired).await;
        let repaired_target = attach(&repaired, &f, 0).await;
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_7,
        } = after
        else {
            panic!("snapshot");
        };
        let continuous = Box::new(checkpoint_7.snapshot);
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_8,
        } = call(
            &repaired,
            904,
            Method::SessionCheckpoint {
                trace_records: vec![],
                target: repaired_target.clone(),
            },
        )
        .await
        else {
            panic!("snapshot");
        };
        let reconnected = Box::new(checkpoint_8.snapshot);
        assert_eq!(
            continuous, reconnected,
            "reconnect preserves the parked native cut"
        );
        native.inner.unpark_projection_worker();
        f.gates[0].release();
        loop {
            if let NotificationMethod::View { view, .. } =
                repaired.next_notification().await.notification
                && view.snapshot.attempt.as_ref().is_some_and(|attempt| {
                    matches!(
                        attempt.phase,
                        crate::session_view::snapshot::ViewAttemptPhase::Settled { .. }
                    )
                })
            {
                break;
            }
        }
        native.inner.park_projection_worker();
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_9,
        } = call(
            &repaired,
            905,
            Method::SessionCheckpoint {
                trace_records: vec![],
                target: repaired_target,
            },
        )
        .await
        else {
            panic!("snapshot");
        };
        let settled = Box::new(checkpoint_9.snapshot);
        repaired.close();
        let final_connection = AppServerConnection::new(f.host.clone());
        initialize(&final_connection).await;
        let final_target = attach(&final_connection, &f, 0).await;
        let MethodResult::Checkpoint {
            checkpoint: checkpoint_10,
        } = call(
            &final_connection,
            906,
            Method::SessionCheckpoint {
                trace_records: vec![],
                target: final_target,
            },
        )
        .await
        else {
            panic!("snapshot");
        };
        let final_snapshot = Box::new(checkpoint_10.snapshot);
        assert_eq!(
            settled, final_snapshot,
            "terminal reconnect preserves the parked native cut"
        );
        native.inner.unpark_projection_worker();
        final_connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn completed_response_cut_is_shared_by_branch_and_fork_and_distinct_from_retry() {
    Box::pin(bounded(async {
        use rustx_session::Session;
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use crate::local_runtime::session::LineageSide;
        use rustx_transcript::message::types::{AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock, UserContentBlock, UserSource};
        use rustx_transcript::message::content::TextBlock;
        use rustx_transcript::model::finish::ModelFinishReason;
        use crate::runtime::identity::{AttemptId, EventId, MessageId};
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store = Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        let event = |attempt: &str, kind| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!("lineage-event-{}", store.presentation_frontier().unwrap() + 1)), sequence: 0,
            conversation_id: source.active_conversation_id.clone(), attempt_id: Some(AttemptId::new(attempt)), turn_id: None,
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(), event: kind,
        };
        for (input, output, attempt) in [("user-a", "assistant-a", "a"), ("user-b", "assistant-b", "b")] {
            let accepted = store.accept_inbound(rustx_session::InboundDraft {
                message_id: Some(MessageId::new(input)), source: UserSource::Human, kind: InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock { text: input.into() })],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(), correlation: None,
            }).unwrap();
            store.append_fixture_event(event(attempt, RuntimeEvent::AttemptStarted { attempt_id: AttemptId::new(attempt) })).unwrap();
            store.adopt_pending_batch(accepted.sequence, Some(AttemptId::new(attempt))).unwrap();
            crate::session_view::response::tests::request(&store, attempt, 0, Some(rustx_model::types::ModelUsage { input_tokens: Some(100), output_tokens: Some(20), total_tokens: Some(120), details: None }));
            store.append_canonical_with_event(&MessageBlock::Assistant(AssistantMessageBlock { aborted: false, id: MessageId::new(output),
                content: vec![AssistantContentBlock::Text(TextBlock { text: output.into() })] }),
                event(attempt, RuntimeEvent::AssistantMessageCommitted { aborted: false, message_id: MessageId::new(output) })).unwrap();
            store.append_fixture_event(event(attempt, RuntimeEvent::AttemptCompleted { attempt_id: AttemptId::new(attempt), finish_reason: ModelFinishReason::Stop })).unwrap();
        }
        let revision = store.message_append_revision(&MessageId::new("assistant-b")).unwrap().unwrap();
        let original = store.load_canonical().unwrap();
        drop(access);
        let connection = AppServerConnection::new(f.host.clone()); initialize(&connection).await;
        for (index, fork) in [false, true].into_iter().enumerate() {
            let method = if fork { Method::SessionFork { numbered_title: false, correlation: uuid::Uuid::new_v4().to_string(), session_id: source.id.clone(), node_id: Some(source.active_node.clone()), surface_revision: revision, boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("assistant-b")}, side: LineageSide::After } }
                else { Method::SessionBranch { session_id: source.id.clone(), node_id: source.active_node.clone(), surface_revision: revision, boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("assistant-b")}, side: LineageSide::After } };
            let MethodResult::SessionTransition { session, editor, .. } = call(&connection, 4000 + i64::try_from(index).unwrap(), method).await else { panic!("lineage transition") };
            assert_eq!(session.id == source.id, !fork);
            assert!(editor.is_none());
            let destination = controller.acquire_session(&session.id, Some(&session.active_node)).await.unwrap();
            let copied = Session::open_existing(session.active_conversation_id, &destination.database_path).unwrap();
            let messages = copied.load_canonical().unwrap(); assert_eq!(messages.len(), 4);
            assert!(matches!(&messages[3], MessageBlock::Assistant(a) if a.content == match &original[3] { MessageBlock::Assistant(a) => a.content.clone(), _ => unreachable!() }));
            let mut projected = crate::observation::transcript::transcript_page_view(copied.load_transcript_page(None, 64).unwrap()).unwrap();
            crate::session_view::response::native_oracle_decorate(&copied, &mut projected).unwrap();
            let tail = projected.entries.last().unwrap().completed_response.clone().unwrap();
            assert_eq!(tail.closing_message_id, Some(rustx_session::working_set::message_id_of(&messages[3])));
            assert_eq!(tail.retry_message_id, Some(rustx_session::working_set::message_id_of(&messages[2])));
            assert_eq!(tail.origin.conversation_id, source.active_conversation_id);
            assert_eq!(tail.usage.as_ref().unwrap().total_tokens, Some(120));
            assert_eq!(tail.timing.as_ref().unwrap().generation_ms, Some(1280));
            assert_eq!(projected.entries.iter().filter(|entry| entry.completed_response.is_some()).count(), 2);
            let totals = projected.statistics.unwrap();
            assert_eq!((totals.turns, totals.model_requests, totals.requests_with_usage, totals.completed_responses), (2, 2, 2, 2));
            assert_eq!(totals.reported_usage.unwrap().total_tokens, Some(240));
            assert!(totals.latest_turn.is_none());
            assert_eq!(crate::context::occupancy::read(&copied, 0).unwrap().unwrap().input_tokens, 100);
            assert_eq!(copied.read_events(None, 128).unwrap().events, [] as [rustx_events::types::RuntimeEventEnvelope; 0]);
            let child_id = session.id.clone(); let child_node = session.active_node.clone();
            drop(copied); drop(destination);
            let MethodResult::Attached { target: child_target, .. } = call(&connection, 4198, Method::SessionAttach { thread_id: f.manager.sessions.read_node(&child_id, &child_node).await.unwrap().conversation_id }).await else { panic!("attach inherited lineage") };
            let MethodResult::Checkpoint {checkpoint:attached}=call(&connection,41980,Method::SessionCheckpoint{target:child_target.clone(),trace_records:vec![]}).await else {panic!("checkpoint")};
            assert_eq!(attached.snapshot.transcript.entries.last().unwrap().completed_response.as_ref(), Some(&tail));
            call(&connection, 4199, Method::SessionDetach { target: child_target }).await;
            for again_fork in [false, true] {
                let method = if again_fork { Method::SessionFork { numbered_title: false, correlation: uuid::Uuid::new_v4().to_string(), session_id: child_id.clone(), node_id: Some(child_node.clone()), surface_revision: tail.surface_revision, boundary: tail.closing_locator.clone(), side: LineageSide::After } }
                    else { Method::SessionBranch { session_id: child_id.clone(), node_id: child_node.clone(), surface_revision: tail.surface_revision, boundary: tail.closing_locator.clone(), side: LineageSide::After } };
                let MethodResult::SessionTransition { session: grandchild, editor, .. } = call(&connection, 4200, method).await else { panic!("inherited continuation") };
                assert!(editor.is_none());
                if !fork && !again_fork {
                    let mut before = None;
                    let mut seen = std::collections::BTreeSet::new();
                    loop {
                        let MethodResult::SessionTraceHistory { page, .. } = call(&connection, 4202, Method::SessionTraceHistory {
                            session_id: grandchild.id.clone(), node_id: Some(grandchild.active_node.clone()), before, limit: 1,
                        }).await else { panic!("grandchild trace page") };
                        assert!(page.records.len() <= 1);
                        for record in &page.records {
                            assert!(seen.insert(record.id.clone()), "older pages must advance");
                            let cut = &page.record_cuts[&record.id];
                            assert_eq!(cut.conversation_id, grandchild.active_conversation_id);
                            assert_eq!(cut.source_cut.as_ref().unwrap().read.conversation_id, source.active_conversation_id);
                        }
                        before = page.next_cursor;
                        if before.is_none() { break; }
                    }
                    assert!(seen.len() >= 4, "the grandchild retains both original turns");
                }
            }
            let MethodResult::SessionTransition { session: retry, editor: Some(input), .. } = call(&connection, 4201, Method::SessionBranch { session_id: child_id.clone(), node_id: child_node.clone(), surface_revision: tail.surface_revision, boundary: tail.retry_locator.clone().unwrap(), side: LineageSide::Before }).await else { panic!("inherited retry") };
            let input=read_editor(&connection,input).await;
        assert_eq!(input, vec![UserInputBlock::Text(TextBlock { text: "user-b".into() })]);
            let retry_access = controller.acquire_session(&retry.id, Some(&retry.active_node)).await.unwrap();
            let retry_store = Session::open_existing(retry.active_conversation_id, &retry_access.database_path).unwrap();
            assert_eq!(retry_store.load_canonical().unwrap().len(), 2);
            let child = controller.acquire_session(&child_id, Some(&child_node)).await.unwrap();
            let reopened = Session::open_existing(child.node.conversation_id.clone(), &child.database_path).unwrap();
            assert_eq!(reopened.load_canonical().unwrap(), messages);
            let mut reopened_page = crate::observation::transcript::transcript_page_view(reopened.load_transcript_page(None, 64).unwrap()).unwrap();
            crate::session_view::response::native_oracle_decorate(&reopened, &mut reopened_page).unwrap();
            assert_eq!(reopened_page.entries.last().unwrap().completed_response.as_ref(), Some(&tail));
            rejected(&connection, Method::SessionBranch { session_id: child_id, node_id: child_node, surface_revision: rustx_session::working_set::SurfaceRevision::new(tail.surface_revision.get() + 1), boundary: tail.closing_locator, side: LineageSide::After }).await;

        }
        let MethodResult::SessionTransition { session, editor: Some(input), .. } = call(&connection, 4010, Method::SessionBranch {
            session_id: source.id.clone(), node_id: source.active_node.clone(), surface_revision: revision, boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("user-b")}, side: LineageSide::Before,
        }).await else { panic!("retry cut") };
        let input=read_editor(&connection,input).await;
        assert_eq!(input, vec![UserInputBlock::Text(TextBlock { text: "user-b".into() })]);
        let destination = controller.acquire_session(&session.id, Some(&session.active_node)).await.unwrap();
        let retry_conversation = session.active_conversation_id.clone();
        let retry = Session::open_existing(session.active_conversation_id, &destination.database_path).unwrap();
        assert_eq!(retry.load_canonical().unwrap().len(), 2);
        let MethodResult::SessionTraceHistory { page: lineage_page, .. } = call(&connection, 41_981, Method::SessionTraceHistory {
            session_id: session.id.clone(), node_id: Some(session.active_node.clone()), before: None, limit: 32,
        }).await else { panic!("composed lineage trace") };
        assert_ne!(lineage_page.records.len(), 0);
        assert!(lineage_page.records.iter().all(|record| record.id.strip_prefix("trace:")
            .and_then(|value| value.parse::<u128>().ok()).is_some_and(|value| value >= 1 << 64)));
        let selected_cut = lineage_page.read_cut.clone().unwrap();
        assert_eq!(selected_cut.conversation_id, retry_conversation);
        assert_eq!(
            selected_cut.source_cut.unwrap().read.conversation_id,
            retry_conversation
        );
        let ancestor_record = lineage_page.records.first().unwrap();
        let ancestor_cut = lineage_page.record_cuts.get(&ancestor_record.id).unwrap();
        assert_eq!(ancestor_cut.conversation_id, retry_conversation);
        assert_eq!(
            ancestor_cut.source_cut.as_ref().unwrap().read.conversation_id,
            source.active_conversation_id
        );
        let mut retried = crate::observation::transcript::transcript_page_view(retry.load_transcript_page(None, 64).unwrap()).unwrap();
        crate::session_view::response::native_oracle_decorate(&retry, &mut retried).unwrap();
        let totals = retried.statistics.unwrap();
        assert_eq!((totals.turns, totals.model_requests, totals.completed_responses), (1, 1, 1));
        assert_eq!(totals.reported_usage.unwrap().total_tokens, Some(120));
        rejected(&connection, Method::SessionBranch { session_id: source.id.clone(), node_id: source.active_node.clone(), surface_revision: rustx_session::working_set::SurfaceRevision::new(revision.get() + 1), boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("assistant-b")}, side: LineageSide::After }).await;
        rejected(&connection, Method::SessionBranch { session_id: source.id.clone(), node_id: source.active_node.clone(), surface_revision: revision, boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("user-b")}, side: LineageSide::After }).await;
        assert_eq!(store.load_canonical().unwrap(), original);
        drop(destination); drop(retry);
        hook_lineage::same_head_and_intermediate_cuts(&controller, &connection, source, &store).await;
        drop(store); f.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ancestor_lineage_cut_survives_later_turns_on_the_source_version() {
    Box::pin(bounded(async {
        use crate::local_runtime::session::LineageSide;
        use crate::runtime::identity::{AttemptId, ConversationId, EventId, MessageId};
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_session::Session;
        use rustx_transcript::message::content::TextBlock;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock,
            UserContentBlock, UserSource,
        };
        use rustx_transcript::model::finish::ModelFinishReason;
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        let event = |attempt: &str, kind| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!(
                "ancestor-cut-event-{}",
                store.presentation_frontier().unwrap() + 1
            )),
            sequence: 0,
            conversation_id: source.active_conversation_id.clone(),
            attempt_id: Some(AttemptId::new(attempt)),
            turn_id: None,
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            event: kind,
        };
        let turn = |input: &str, output: &str, attempt: &str| {
            let accepted = store
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: Some(MessageId::new(input)),
                    source: UserSource::Human,
                    kind: InboundKind::Message,
                    content: vec![UserContentBlock::Text(TextBlock { text: input.into() })],
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                    correlation: None,
                })
                .unwrap();
            store
                .append_fixture_event(event(
                    attempt,
                    RuntimeEvent::AttemptStarted {
                        attempt_id: AttemptId::new(attempt),
                    },
                ))
                .unwrap();
            store
                .adopt_pending_batch(accepted.sequence, Some(AttemptId::new(attempt)))
                .unwrap();
            crate::session_view::response::tests::request(&store, attempt, 0, None);
            store
                .append_canonical_with_event(
                    &MessageBlock::Assistant(AssistantMessageBlock {
                        aborted: false,
                        id: MessageId::new(output),
                        content: vec![AssistantContentBlock::Text(TextBlock {
                            text: output.into(),
                        })],
                    }),
                    event(
                        attempt,
                        RuntimeEvent::AssistantMessageCommitted {
                            aborted: false,
                            message_id: MessageId::new(output),
                        },
                    ),
                )
                .unwrap();
            store
                .append_fixture_event(event(
                    attempt,
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: AttemptId::new(attempt),
                        finish_reason: ModelFinishReason::Stop,
                    },
                ))
                .unwrap();
        };
        turn("user-a", "assistant-a", "a");
        turn("user-b", "assistant-b", "b");
        let revision = store
            .message_append_revision(&MessageId::new("assistant-b"))
            .unwrap()
            .unwrap();
        drop(access);
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition { session, .. } = call(
            &connection,
            4010,
            Method::SessionBranch {
                session_id: source.id.clone(),
                node_id: source.active_node.clone(),
                surface_revision: revision,
                boundary: CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("user-b"),
                },
                side: LineageSide::Before,
            },
        )
        .await
        else {
            panic!("edit branch")
        };
        let history = || Method::SessionTraceHistory {
            session_id: session.id.clone(),
            node_id: Some(session.active_node.clone()),
            before: None,
            limit: 32,
        };
        let MethodResult::SessionTraceHistory { page: first, .. } =
            call(&connection, 5001, history()).await
        else {
            panic!("lineage page")
        };
        let ancestor = first
            .records
            .iter()
            .find(|record| record.kind == crate::observation::trace::TraceKind::User)
            .expect("inherited user-a row")
            .clone();
        let held_cut = first
            .record_cuts
            .get(&ancestor.id)
            .expect("ancestor-owned cut")
            .clone();
        assert_eq!(held_cut.conversation_id, session.active_conversation_id);
        assert_eq!(
            held_cut.source_cut.as_ref().unwrap().read.conversation_id,
            source.active_conversation_id
        );
        let held_bound = held_cut.source_cut.as_ref().unwrap().ledger_through;
        let MethodResult::SessionTraceHistoryDetail { page: detail, .. } = call(
            &connection,
            5002,
            Method::SessionTraceHistoryDetail {
                session_id: session.id.clone(),
                node_id: Some(session.active_node.clone()),
                record_id: ancestor.id.clone(),
            },
        )
        .await
        else {
            panic!("ancestor detail")
        };
        let held_detail_cut = detail.read_cut.clone();
        let detail_domain = detail.domain.clone();
        let page_read = |cut: crate::observation::cut::ViewSources| Method::SessionTracePage {
            session_id: session.id.clone(),
            node_id: Some(session.active_node.clone()),
            cut,
            domain: detail_domain.clone(),
            offset: 0,
            limit: 32,
        };
        let MethodResult::CheckpointPage { page: before_turn } =
            call(&connection, 5003, page_read(held_detail_cut.clone())).await
        else {
            panic!("held ancestor page")
        };
        turn("user-c", "assistant-c", "c");
        let MethodResult::SessionTraceHistory { page: second, .. } =
            call(&connection, 5004, history()).await
        else {
            panic!("lineage page after source turn")
        };
        let renewed = second
            .record_cuts
            .get(&ancestor.id)
            .expect("renewed ancestor cut")
            .clone();
        assert_eq!(
            held_cut, renewed,
            "a later source turn must not move an ancestor cut a client already holds"
        );
        assert_eq!(
            renewed.source_cut.as_ref().unwrap().ledger_through,
            held_bound,
            "the ancestor keeps its own finite bound"
        );
        let MethodResult::SessionTraceHistoryDetail {
            page: after_turn, ..
        } = call(
            &connection,
            5005,
            Method::SessionTraceHistoryDetail {
                session_id: session.id.clone(),
                node_id: Some(session.active_node.clone()),
                record_id: ancestor.id.clone(),
            },
        )
        .await
        else {
            panic!("renewed ancestor detail")
        };
        assert_eq!(
            after_turn.read_cut, held_detail_cut,
            "renewal keeps the exact cut a client already holds"
        );
        let MethodResult::CheckpointPage { page: after_held } =
            call(&connection, 5006, page_read(held_detail_cut.clone())).await
        else {
            panic!("held ancestor page after source turn")
        };
        assert_eq!(
            (after_turn.domain, after_turn.total, after_turn.items),
            (detail_domain.clone(), detail.total, detail.items)
        );
        assert_eq!(
            (&after_held.domain, after_held.total, &after_held.items),
            (&before_turn.domain, before_turn.total, &before_turn.items)
        );
        let gate = std::sync::Arc::new(crate::runtime::driver::Gate::default());
        controller.install_trace_observation_read_gate(gate.clone());
        let release = gate.arm_scoped();
        let method = page_read(held_detail_cut.clone());
        let response = async {
            let worker = call(&connection, 5007, method);
            tokio::pin!(worker);
            tokio::select! {
                () = gate.wait_entered_async() => {},
                _ = &mut worker => panic!("historical read skipped the native gate"),
            }
            turn("user-d", "assistant-d", "d");
            drop(release);
            worker.await
        }
        .await;
        let MethodResult::CheckpointPage { page: concurrent } = response else {
            panic!("held ancestor page during a source turn")
        };
        assert_eq!(concurrent.read_cut, held_detail_cut);
        assert_eq!(concurrent.items, after_held.items);

        let mut foreign_owner = held_detail_cut.clone();
        foreign_owner.conversation_id = source.active_conversation_id.clone();
        assert_eq!(
            rejected(&connection, page_read(foreign_owner)).await,
            ErrorData::ReadCutExpired
        );
        let mut foreign_source = held_detail_cut.clone();
        foreign_source
            .source_cut
            .as_mut()
            .unwrap()
            .read
            .conversation_id = ConversationId::generate();
        assert_eq!(
            rejected(&connection, page_read(foreign_source)).await,
            ErrorData::ReadCutExpired
        );
        let mut moved_outer_bound = held_detail_cut.clone();
        moved_outer_bound.through += 1;
        assert_eq!(
            rejected(&connection, page_read(moved_outer_bound)).await,
            ErrorData::ReadCutExpired
        );
        let mut moved_bound = held_detail_cut;
        moved_bound.source_cut.as_mut().unwrap().read.journal += 1;
        assert_eq!(
            rejected(&connection, page_read(moved_bound)).await,
            ErrorData::ReadCutExpired
        );
        drop(store);
        f.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_history_is_readable_before_and_during_runtime_preparation() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let connection = std::sync::Arc::new(AppServerConnection::new(f.host.clone()));
        initialize(&connection).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        let read = || Method::SessionHistory {
            statistics: false,
            session_id: f.sessions[0].id.clone(),
            node_id: None,
            at: rustx_session::reading::ConversationWindowAt::Latest,
            limit: 32,
        };
        let MethodResult::SessionHistory {
            conversation_id,
            window,
        } = call(&connection, 500, read()).await
        else {
            panic!("history");
        };
        assert_eq!(conversation_id, id);
        assert_eq!(window.cut.conversation_id, id);
        assert!(window.page.entries.is_empty());
        let stats = || Method::SessionStatistics {
            session_id: f.sessions[0].id.clone(),
            node_id: None,
        };
        let cold = call(&connection, 504, stats()).await;
        let captured = window.clone();
        let outline = || Method::ConversationTurns {
            session_id: f.sessions[0].id.clone(),
            node_id: Some(f.sessions[0].active_node.clone()),
            offset: None,
            limit: 64,
        };
        let MethodResult::ConversationTurns { page } = call(&connection, 503, outline()).await
        else {
            panic!("cold outline");
        };
        assert_eq!(page.cut, window.cut);
        assert_eq!(page.total, 0);
        assert_eq!(
            probe.compositions.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(connection.attachment_counts(), (0, 0));
        probe.before_compose.arm();
        let worker = connection.clone();
        let session = f.sessions[0].clone();
        let attaching = tokio::spawn(async move { attach_session(&worker, &session).await });
        probe.before_compose.entered().await;
        assert_eq!(
            rejected(&connection, outline()).await,
            ErrorData::StaleRuntime
        );
        assert_eq!(
            rejected(&connection, read()).await,
            ErrorData::StaleRuntime,
            "an allocated Loading owner cannot silently become a cold Store-head read"
        );
        assert_eq!(
            window, captured,
            "the already-captured nonactivated native page remains unchanged"
        );
        assert_eq!(window.cut.conversation_id, id);
        assert_eq!(call(&connection, 505, stats()).await, cold);
        assert!(!attaching.is_finished());
        assert_eq!(connection.attachment_counts(), (0, 1));
        probe.before_compose.release();
        let target = attaching.await.unwrap();
        assert_eq!(target.conversation_id, id);
        let MethodResult::SessionHistory {
            conversation_id,
            window: installed,
        } = call(&connection, 502, read()).await
        else {
            panic!("genuine installed-owner history cut");
        };
        assert_eq!(conversation_id, id);
        assert_eq!(installed.cut.conversation_id, id);
        assert!(installed.page.entries.is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t08_t13_t15_editor_and_origin_history_use_finite_native_ledger_identity() {
    bounded(async {
        use rustx_session::Session;
        use crate::local_runtime::session::LineageSide;
        use rustx_transcript::message::types::{InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource};
        use crate::runtime::identity::MessageId;
        let fixture = Fixture::with_session_count(None, 1).await;
        let source = &fixture.sessions[0];
        let controller = fixture.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store = Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        let original_id = MessageId::new("original-id:".to_owned() + &"水".repeat(400_000));
        let text = "🙂water\n".repeat(40_000);
        store.append_canonical(&MessageBlock::User(UserMessageBlock {
            id: original_id.clone(), source:UserSource::Human, kind:InboundKind::Message, timestamp:None,
            content:vec![UserContentBlock::Text(rustx_transcript::message::content::TextBlock { text:text.clone() })],
        })).unwrap();
        let header = store.message_header(&original_id).unwrap().unwrap();
        let locator = CanonicalContentLocator::ByLedgerPosition { position:header.ledger_position.unwrap() };
        let revision = store.observation_read_cut().unwrap().surface_revision;
        drop(store);
        drop(access);
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let receipt = call(&connection, 46_700, Method::SessionFork {
            numbered_title: false,
            correlation: uuid::Uuid::new_v4().to_string(),
            session_id:source.id.clone(), node_id:None, surface_revision:revision,
            boundary:locator.clone(), side:LineageSide::Before,
        }).await;
        assert!(serde_json::to_vec(&receipt).unwrap().len() < 8192);
        let MethodResult::SessionTransition { session, editor:Some(editor), .. } = receipt else { panic!("bounded fork receipt"); };
        let (_retained, origin) = controller.acquire_read_origin(&session.id, &session.active_node).await.unwrap();
        assert_eq!(origin.source_locator, locator);
        let recovered = read_editor(&connection, editor.clone()).await;
        assert_eq!(recovered, vec![crate::local_runtime::session::uploads::UserInputBlock::Text(rustx_transcript::message::content::TextBlock {text})]);
        let MethodResult::SessionHistory { window, .. } = call(&connection, 46_701, Method::SessionNodeOriginHistory {
            session_id:session.id.clone(), node_id:session.active_node.clone(), limit:32,
        }).await else { panic!("finite original history anchor"); };
        assert!(serde_json::to_vec(&window).unwrap().len() <= 786_432);
        assert!(window.page.content.iter().chain(window.page.deferred_entries.iter().flat_map(|entry| entry.content.iter())).any(|entry| matches!(&entry.content_ref.source, rustx_observation::content::ContentSource::CanonicalMessageBlock { locator: found, .. } if found == &locator)));
        let mut foreign = editor;
        foreign.source_node = session.active_node;
        rejected(&connection, Method::SessionEditorRead { locator:foreign, block_index:0, offset:0, max_bytes:1 }).await;
        fixture.close().await;
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projection_detail_resumes_after_the_last_delivered_activation() {
    bounded(async {
        use rustx_model::context::checkpoint::ProjectionActivationId;

        use crate::runtime::identity::MessageId;
        use rustx_session::Session;
        use rustx_transcript::message::types::{
            InboundKind, MessageBlock, UserMessageBlock, UserSource,
        };
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new("canonical-source"),
                content: input("immutable execution content"),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }))
            .unwrap();
        let text = "\u{0001}".repeat(16 * 1024);
        for i in 1..=4 {
            let value = crate::scripted_suites::support::context::checkpoint_fixture(
                &store,
                &format!("P{i}"),
                1,
                &text,
            );
            store
                .commit_projection(
                    crate::scripted_suites::support::context::checkpoint_commit_fixture(
                        &store, value, None,
                    ),
                )
                .unwrap();
        }
        drop(store);
        drop(access);
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        let mut after = ProjectionActivationId(0);
        for i in 1..=4 {
            let MethodResult::Projections { page } = call(
                &connection,
                30 + i64::try_from(i).unwrap(),
                Method::Projections {
                    target: target.clone(),
                    after,
                    limit: 64,
                },
            )
            .await
            else {
                panic!("native timeline")
            };
            assert_eq!(page.records.len(), 1);
            assert_eq!(page.records[0].activation_id.0, i);
            assert!(
                serde_json::to_vec(&page).unwrap().len()
                    <= crate::observation::trace::bounds::TRACE_PAGE_BYTES
            );
            assert_eq!(
                page.next_activation,
                (i < 4).then_some(ProjectionActivationId(i))
            );
            after = ProjectionActivationId(i);
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projection_history_and_activation_fork_cross_native_app_server_boundary() {
    bounded(async {
        use crate::runtime::identity::MessageId;
        use base64::Engine as _;
        use rustx_model::context::checkpoint::ProjectionActivationId;
        use rustx_model::context::resources::LedgerFrontier;
        use rustx_session::Session;
        use rustx_transcript::message::types::{
            InboundKind, MessageBlock, UserMessageBlock, UserSource,
        };
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        let original = "界 immutable execution content";
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new("canonical-source"),
                content: input(original),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }))
            .unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let cut = store.observation_read_cut().unwrap().read.entry_cut();
        let MethodResult::CheckpointPage { page: blocks } = call(
            &connection,
            27,
            Method::SessionHistoryPage {
                session_id: source.id.clone(),
                node_id: Some(source.active_node.clone()),
                cut: cut.clone(),
                domain: "messages.ledger:1.blocks".into(),
                offset: 0,
                limit: 1,
            },
        )
        .await
        else {
            panic!("original message")
        };
        let range = |offset, max_bytes| Method::SessionHistoryContentRead {
            session_id: source.id.clone(),
            node_id: Some(source.active_node.clone()),
            cut: cut.clone(),
            content_ref: blocks.items[0].content[0].content_ref.as_ref().clone(),
            offset,
            max_bytes,
        };
        let MethodResult::ContentChunk { chunk: prefix } = call(&connection, 28, range(0, 1)).await
        else {
            panic!("first byte")
        };
        assert_eq!(prefix.next_offset, Some(1));
        let first = format!("{} first projected summary", "界".repeat(300));
        for (id, body) in [("P1", first.as_str()), ("P2", "second projected summary")] {
            store
                .commit_projection(
                    crate::scripted_suites::support::context::checkpoint_commit_fixture(
                        &store,
                        crate::scripted_suites::support::context::checkpoint_fixture(
                            &store, id, 1, body,
                        ),
                        None,
                    ),
                )
                .unwrap();
        }
        drop(store);
        drop(access);
        let MethodResult::ContentChunk { chunk: suffix } =
            call(&connection, 29, range(1, 64)).await
        else {
            panic!("remaining bytes after two compactions")
        };
        assert_eq!(suffix.offset, 1);
        assert_eq!(suffix.next_offset, None);
        let decode = |data| {
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap()
        };
        assert_eq!(
            [decode(prefix.data_base64), decode(suffix.data_base64)].concat(),
            original.as_bytes()
        );
        let target = attach(&connection, &f, 0).await;
        let MethodResult::Projections { page } = call(
            &connection,
            30,
            Method::Projections {
                target: target.clone(),
                after: ProjectionActivationId(0),
                limit: 16,
            },
        )
        .await
        else {
            panic!("native timeline")
        };
        assert_eq!(page.records.len(), 2);
        assert!(
            page.next_activation.is_none(),
            "the terminal historical page has no phantom continuation"
        );
        assert_eq!(
            page.records[0].activation_ledger,
            page.records[1].activation_ledger
        );
        assert!(
            page.records
                .iter()
                .all(|p| p.destination_installation.is_none())
        );
        for (index, expected) in [(0, first.as_str()), (1, "second projected summary")] {
            assert!(
                page.records[index]
                    .summary_preview
                    .as_ref()
                    .is_some_and(|summary| summary.text.contains(expected)),
                "the compaction record serves the summary expansion"
            );
            let MethodResult::SessionTransition { session, .. } = call(
                &connection,
                50,
                Method::SessionForkProjection {
                    correlation: uuid::Uuid::new_v4().to_string(),
                    session_id: source.id.clone(),
                    node_id: Some(source.active_node.clone()),
                    ledger: LedgerFrontier(1),
                    activation: page.records[index].activation_id,
                },
            )
            .await
            else {
                panic!("activation fork")
            };
            let access = controller.acquire_session(&session.id, None).await.unwrap();
            let child = Session::open_existing(
                session.active_conversation_id.clone(),
                &access.database_path,
            )
            .unwrap();
            let inherited = child.projection_head().unwrap().unwrap();
            assert!(inherited.activation.destination_installation.is_some());
            assert_eq!(
                inherited.activation.origin.conversation_id,
                source.active_conversation_id
            );
            assert!(
                serde_json::to_string(&child.projected_history().unwrap().messages.to_vec())
                    .unwrap()
                    .contains(expected)
            );
            assert!(
                child
                    .read_events(None, 64)
                    .unwrap()
                    .events
                    .iter()
                    .all(|e| !matches!(
                        e.event,
                        rustx_events::types::RuntimeEvent::CompactionCompleted { .. }
                    ))
            );
        }
        assert!(
            f.provider.request_bodies().is_empty(),
            "historical reads and forks start no model request"
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tree_nodes_advertised_history_cut_survives_its_next_turn() {
    bounded(async {
        use crate::local_runtime::session::LineageSide;
        use crate::runtime::identity::{AttemptId, EventId, MessageId};
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_session::Session;
        use rustx_transcript::message::content::TextBlock;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock,
            UserContentBlock, UserSource,
        };
        use rustx_transcript::model::finish::ModelFinishReason;
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        let event = |attempt: &str, kind| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!(
                "tree-cut-event-{}",
                store.presentation_frontier().unwrap() + 1
            )),
            sequence: 0,
            conversation_id: source.active_conversation_id.clone(),
            attempt_id: Some(AttemptId::new(attempt)),
            turn_id: None,
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            event: kind,
        };
        let turn = |input: &str, output: &str, attempt: &str| {
            let accepted = store
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: Some(MessageId::new(input)),
                    source: UserSource::Human,
                    kind: InboundKind::Message,
                    content: vec![UserContentBlock::Text(TextBlock { text: input.into() })],
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                    correlation: None,
                })
                .unwrap();
            store
                .append_fixture_event(event(
                    attempt,
                    RuntimeEvent::AttemptStarted {
                        attempt_id: AttemptId::new(attempt),
                    },
                ))
                .unwrap();
            store
                .adopt_pending_batch(accepted.sequence, Some(AttemptId::new(attempt)))
                .unwrap();
            crate::session_view::response::tests::request(&store, attempt, 0, None);
            store
                .append_canonical_with_event(
                    &MessageBlock::Assistant(AssistantMessageBlock {
                        aborted: false,
                        id: MessageId::new(output),
                        content: vec![AssistantContentBlock::Text(TextBlock {
                            text: output.into(),
                        })],
                    }),
                    event(
                        attempt,
                        RuntimeEvent::AssistantMessageCommitted {
                            aborted: false,
                            message_id: MessageId::new(output),
                        },
                    ),
                )
                .unwrap();
            store
                .append_fixture_event(event(
                    attempt,
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: AttemptId::new(attempt),
                        finish_reason: ModelFinishReason::Stop,
                    },
                ))
                .unwrap();
        };
        turn("tree-user-a", "tree-assistant-a", "tree-a");
        let revision = store
            .message_append_revision(&MessageId::new("tree-assistant-a"))
            .unwrap()
            .unwrap();
        drop(access);
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition { session, .. } = call(
            &connection,
            4100,
            Method::SessionBranch {
                session_id: source.id.clone(),
                node_id: source.active_node.clone(),
                surface_revision: revision,
                boundary: CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("tree-assistant-a"),
                },
                side: LineageSide::After,
            },
        )
        .await
        else {
            panic!("tree branch")
        };
        let MethodResult::SessionHistory { window, .. } = call(
            &connection,
            4101,
            Method::SessionHistory {
                statistics: false,
                session_id: session.id.clone(),
                node_id: Some(session.active_node.clone()),
                at: rustx_session::reading::ConversationWindowAt::Latest,
                limit: 32,
            },
        )
        .await
        else {
            panic!("tree history")
        };
        let advertised = window
            .page
            .source_cut
            .expect("advertised entry cut")
            .read
            .entry_cut();
        assert_eq!(advertised.conversation_id, session.active_conversation_id);
        let read_page = |id: i64, cut: rustx_session::reading::EntryReadCut| {
            let connection = &connection;
            let session = &session;
            async move {
                connection
                    .handle_request(Request {
                        jsonrpc: JsonRpcVersion::V2,
                        id: RequestId::Integer(id),
                        call: Method::SessionHistoryPage {
                            session_id: session.id.clone(),
                            node_id: Some(session.active_node.clone()),
                            cut,
                            domain: "messages".into(),
                            offset: 0,
                            limit: 32,
                        },
                    })
                    .await
            }
        };
        assert!(
            matches!(
                read_page(4102, advertised.clone()).await,
                Response::Success(_)
            ),
            "the advertised cut is served while the node still has no own entries"
        );
        let child = Session::open_bound_existing(
            session.active_conversation_id.clone(),
            &f.manager
                .session_controller()
                .acquire_session(&session.id, Some(&session.active_node))
                .await
                .unwrap()
                .database_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        let child_event = |kind| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!(
                "tree-cut-event-b-{}",
                child.presentation_frontier().unwrap() + 1
            )),
            sequence: 0,
            conversation_id: session.active_conversation_id.clone(),
            attempt_id: Some(AttemptId::new("tree-b")),
            turn_id: None,
            timestamp: chrono::DateTime::from_timestamp(1_700_000_001, 0).unwrap(),
            event: kind,
        };
        let accepted = child
            .accept_inbound(rustx_session::InboundDraft {
                message_id: Some(MessageId::new("tree-user-b")),
                source: UserSource::Human,
                kind: InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "next".into(),
                })],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_001, 0).unwrap(),
                correlation: None,
            })
            .unwrap();
        child
            .append_fixture_event(child_event(RuntimeEvent::AttemptStarted {
                attempt_id: AttemptId::new("tree-b"),
            }))
            .unwrap();
        child
            .adopt_pending_batch(accepted.sequence, Some(AttemptId::new("tree-b")))
            .unwrap();
        crate::session_view::response::tests::request(&child, "tree-b", 0, None);
        child
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("tree-assistant-b"),
                    content: vec![AssistantContentBlock::Text(TextBlock {
                        text: "next".into(),
                    })],
                }),
                child_event(RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: MessageId::new("tree-assistant-b"),
                }),
            )
            .unwrap();
        child
            .append_fixture_event(child_event(RuntimeEvent::AttemptCompleted {
                attempt_id: AttemptId::new("tree-b"),
                finish_reason: ModelFinishReason::Stop,
            }))
            .unwrap();
        let page = read_page(4103, advertised.clone()).await;
        assert!(
            matches!(page, Response::Success(_)),
            "the advertised history cut must survive the node's next turn: {page:?}"
        );
        drop(child);
        drop(store);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_trace_reads_survive_cache_replacement_and_mutation_advance() {
    bounded(async {
        use base64::Engine as _;
        let f = Fixture::with_session_count(None, 1).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        let session_id = f.sessions[0].id.clone();
        let original_text = format!("{} DurableTrajectoryNeedle", "αβγ\n".repeat(6_000));
        call(
            &connection,
            6100,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: vec![crate::app_server::protocol::UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: original_text.clone(),
                    },
                )],
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        f.gates[0].release();
        let id = f.id(0).await;
        let runtime = f
            .manager
            .load(&session_id, None)
            .await
            .unwrap()
            .inspect_runtime()
            .unwrap();
        let mut wait_turns = 0;
        loop {
            let MethodResult::Trace {
                page: live_trace, ..
            } = call(
                &connection,
                6101 + wait_turns,
                Method::Trace {
                    target: target.clone(),
                    before: None,
                    limit: 32,
                    records: Vec::new(),
                },
            )
            .await
            else {
                panic!("live trace");
            };
            if live_trace.records.iter().any(|r| {
                r.kind == crate::observation::trace::TraceKind::Request
                    && r.state == crate::observation::trace::TraceState::Completed
            }) {
                break;
            }
            wait_turns += 1;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let MethodResult::Trace {
            page: live_trace, ..
        } = call(
            &connection,
            6200,
            Method::Trace {
                target: target.clone(),
                before: None,
                limit: 32,
                records: Vec::new(),
            },
        )
        .await
        else {
            panic!("live trace page");
        };
        let live_cut = live_trace
            .read_cut
            .clone()
            .expect("live trace must carry a ViewSources");
        assert_eq!(
            live_cut.source_cut.as_ref().unwrap().read.journal,
            live_cut.through
        );
        let request_record = live_trace
            .records
            .iter()
            .find(|record| record.kind == crate::observation::trace::TraceKind::Request)
            .expect("turn 1 request record")
            .clone();
        let request_seq = request_record
            .id
            .strip_prefix("trace:")
            .expect("trace sequence")
            .to_owned();

        let MethodResult::SessionTraceHistoryDetail {
            page: cold_detail, ..
        } = call(
            &connection,
            6201,
            Method::SessionTraceHistoryDetail {
                session_id: session_id.clone(),
                node_id: None,
                record_id: request_record.id.clone(),
            },
        )
        .await
        else {
            panic!("cold detail");
        };
        let cold_cut = cold_detail.read_cut.clone();
        assert!(cold_cut.live.is_none());

        let messages_domain = format!("{}.request.messages", cold_detail.domain);
        let MethodResult::CheckpointPage { page: msg_page } = call(
            &connection,
            6202,
            Method::SessionTracePage {
                session_id: session_id.clone(),
                node_id: None,
                cut: cold_cut.clone(),
                domain: messages_domain.clone(),
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("turn 1 messages page");
        };
        let user_content_ref = msg_page
            .items
            .iter()
            .flat_map(|item| &item.content)
            .map(|binding| binding.content_ref.as_ref())
            .find(|reference| {
                reference.representation
                    == rustx_observation::content::ContentRepresentation::Utf8Text
                    && reference.readable_end == original_text.len() as u64
            })
            .expect("turn 1 canonical user message ContentRef")
            .clone();

        let MethodResult::ContentChunk { chunk: first } = call(
            &connection,
            62_021,
            Method::SessionHistoryContentRead {
                session_id: session_id.clone(),
                node_id: None,
                cut: cold_cut.source_cut.as_ref().unwrap().read.entry_cut(),
                content_ref: user_content_ref.clone(),
                offset: 0,
                max_bytes: 8191,
            },
        )
        .await
        else {
            panic!("first original range")
        };
        assert_eq!(first.next_offset, Some(8191));
        let prefix = base64::engine::general_purpose::STANDARD
            .decode(first.data_base64)
            .unwrap();
        assert_eq!(prefix, original_text.as_bytes()[..8191]);

        call(
            &connection,
            6203,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: vec![crate::app_server::protocol::UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: "second turn replacing trace cache".into(),
                    },
                )],
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        f.gates[0].release();
        let mut poll = 0;
        loop {
            let MethodResult::Trace { page: later, .. } = call(
                &connection,
                6210 + poll,
                Method::Trace {
                    target: target.clone(),
                    before: None,
                    limit: 32,
                    records: Vec::new(),
                },
            )
            .await
            else {
                panic!("later trace");
            };
            if later
                .records
                .iter()
                .filter(|r| {
                    r.kind == crate::observation::trace::TraceKind::Request
                        && r.state == crate::observation::trace::TraceState::Completed
                })
                .count()
                >= 2
            {
                assert!(
                    later
                        .read_cut
                        .as_ref()
                        .unwrap()
                        .source_cut
                        .as_ref()
                        .unwrap()
                        .read
                        .mutation_revision
                        > live_cut.source_cut.as_ref().unwrap().read.mutation_revision
                );
                let mut mixed = later.read_cut.unwrap();
                let mut narrow = mixed.clone();
                let bound = narrow.source_cut.as_mut().unwrap();
                let earlier = cold_cut.source_cut.as_ref().unwrap();
                bound.ledger_through = earlier.ledger_through;
                bound.read.ledger_through = earlier.ledger_through;
                bound.surface_revision = earlier.surface_revision;
                bound.read.surface_revision = earlier.surface_revision;
                bound.read.transcript = earlier.read.transcript;
                bound.transcript_total = earlier.transcript_total;
                bound.read.transcript_total = earlier.transcript_total;
                mixed.source_cut.as_mut().unwrap().read.through = earlier.read.through;
                for mixed in [mixed, narrow] {
                    for method in [
                        Method::SessionTraceContentRead {
                            session_id: session_id.clone(),
                            node_id: None,
                            cut: mixed.clone(),
                            content_ref: user_content_ref.clone(),
                            offset: 0,
                            max_bytes: 8,
                        },
                        Method::SessionTraceValueRead {
                            session_id: session_id.clone(),
                            node_id: None,
                            cut: mixed,
                            domain: cold_detail.domain.clone(),
                            item_offset: 0,
                            path: Vec::new(),
                            offset: 0,
                            max_bytes: 8,
                        },
                    ] {
                        assert_eq!(
                            rejected(&connection, method).await,
                            ErrorData::ReadCutExpired
                        );
                    }
                }
                break;
            }
            poll += 1;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        drop(runtime);
        let _ = id;

        for (label, held_cut) in [("cold", cold_cut), ("live", live_cut)] {
            let MethodResult::SessionTraceHistoryDetail {
                page: refreshed_detail,
                ..
            } = call(
                &connection,
                6300,
                Method::SessionTraceHistoryDetail {
                    session_id: session_id.clone(),
                    node_id: None,
                    record_id: request_record.id.clone(),
                },
            )
            .await
            else {
                panic!("{label}: SessionTraceHistoryDetail");
            };
            assert_eq!(refreshed_detail.items, cold_detail.items);

            for sub_domain in [
                format!("trace.records.{request_seq}.detail.request.effective_system_prompt"),
                format!("trace.records.{request_seq}.detail.request.tools"),
                format!("trace.records.{request_seq}.context"),
                messages_domain.clone(),
            ] {
                let MethodResult::CheckpointPage { page } = call(
                    &connection,
                    6301,
                    Method::SessionTracePage {
                        session_id: session_id.clone(),
                        node_id: None,
                        cut: held_cut.clone(),
                        domain: sub_domain.clone(),
                        offset: 0,
                        limit: 32,
                    },
                )
                .await
                else {
                    panic!("{label}: SessionTracePage for {sub_domain}");
                };
                assert_eq!(
                    page.read_cut, held_cut,
                    "{label}: SessionTracePage must preserve caller cut for {sub_domain}"
                );
            }

            let MethodResult::CheckpointValueChunk {
                chunk: prompt_chunk,
            } = call(
                &connection,
                6302,
                Method::SessionTraceValueRead {
                    session_id: session_id.clone(),
                    node_id: None,
                    cut: held_cut.clone(),
                    domain: format!(
                        "trace.records.{request_seq}.detail.request.effective_system_prompt"
                    ),
                    item_offset: 0,
                    path: Vec::new(),
                    offset: 0,
                    max_bytes: 4096,
                },
            )
            .await
            else {
                panic!("{label}: SessionTraceValueRead effective_system_prompt");
            };
            assert_eq!(prompt_chunk.cut, held_cut);
            assert!(prompt_chunk.readable_end > 0);

            let mut decoded = prefix.clone();
            let mut offset = first.next_offset.unwrap();
            loop {
                let MethodResult::ContentChunk { chunk } = call(
                    &connection,
                    6303,
                    Method::SessionTraceContentRead {
                        session_id: session_id.clone(),
                        node_id: None,
                        cut: held_cut.clone(),
                        content_ref: user_content_ref.clone(),
                        offset,
                        max_bytes: 8192,
                    },
                )
                .await
                else {
                    panic!("{label}: SessionTraceContentRead");
                };
                assert_eq!(chunk.offset, offset);
                decoded.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_base64)
                        .unwrap(),
                );
                match chunk.next_offset {
                    Some(next) => offset = next,
                    None => break,
                }
            }
            assert_eq!(String::from_utf8(decoded).unwrap(), original_text);
        }

        connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_trace_reads_succeed_across_unloaded_loading_loaded_and_reloaded_states() {
    bounded(async {
        use base64::Engine as _;
        let f = Fixture::with_session_count(None, 1).await;
        let session = f.sessions[0].clone();
        let session_id = session.id.clone();
        let id = f.id(0).await;
        let original_text = format!("{} AllStatesNeedle", "xyz\n".repeat(6_000));

        let initial_conn = AppServerConnection::new(f.host.clone());
        initialize(&initial_conn).await;
        let initial_target = attach(&initial_conn, &f, 0).await;
        call(
            &initial_conn,
            6400,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: initial_target.input_target(),
                content: vec![crate::app_server::protocol::UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: original_text.clone(),
                    },
                )],
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        let read = || Method::SessionRead {
            session_id: session_id.clone(),
            browse: true,
        };
        assert!(matches!(
            call(&initial_conn, 6399, read()).await,
            MethodResult::Session {
                idle_history_generation: None,
                ..
            }
        ));
        f.gates[0].release();
        let mut poll = 0;
        let (request_id, live_cut) = loop {
            let MethodResult::Trace { page, .. } = call(
                &initial_conn,
                6401 + poll,
                Method::Trace {
                    target: initial_target.clone(),
                    before: None,
                    limit: 32,
                    records: Vec::new(),
                },
            )
            .await
            else {
                panic!("live trace");
            };
            if let Some(record) = page.records.iter().find(|r| {
                r.kind == crate::observation::trace::TraceKind::Request
                    && r.state == crate::observation::trace::TraceState::Completed
            }) {
                break (record.id.clone(), page.read_cut.unwrap());
            }
            poll += 1;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(
            live_cut.source_cut.as_ref().unwrap().read.journal,
            live_cut.through
        );
        let MethodResult::SessionTraceHistoryDetail {
            page: initial_detail,
            ..
        } = call(
            &initial_conn,
            6450,
            Method::SessionTraceHistoryDetail {
                session_id: session_id.clone(),
                node_id: None,
                record_id: request_id.clone(),
            },
        )
        .await
        else {
            panic!("initial detail");
        };
        let cold_cut = initial_detail.read_cut.clone();
        let messages_domain = format!("{}.request.messages", initial_detail.domain);
        let MethodResult::CheckpointPage { page: msg_page } = call(
            &initial_conn,
            6451,
            Method::SessionTracePage {
                session_id: session_id.clone(),
                node_id: None,
                cut: cold_cut.clone(),
                domain: messages_domain.clone(),
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("messages page");
        };
        let content_ref = msg_page
            .items
            .iter()
            .flat_map(|item| &item.content)
            .map(|binding| binding.content_ref.as_ref())
            .find(|reference| {
                reference.representation
                    == rustx_observation::content::ContentRepresentation::Utf8Text
                    && reference.readable_end == original_text.len() as u64
            })
            .expect("canonical content ref")
            .clone();
        let latest = || Method::SessionHistory {
            statistics: true,
            session_id: session_id.clone(),
            node_id: None,
            at: rustx_session::reading::ConversationWindowAt::Latest,
            limit: 32,
        };
        let MethodResult::Checkpoint { checkpoint } = call(
            &initial_conn,
            6452,
            Method::SessionCheckpoint {
                target: initial_target.clone(),
                trace_records: Vec::new(),
            },
        )
        .await
        else {
            panic!("live checkpoint")
        };
        let MethodResult::SessionHistory { window, .. } = call(&initial_conn, 6453, latest()).await
        else {
            panic!("resident history")
        };
        assert_eq!(window.statuses, checkpoint.snapshot.statuses);
        let published = f
            .manager
            .published_history(
                &id,
                crate::session_view::history_observation::HistoryDemand::Latest(32),
            )
            .unwrap()
            .unwrap();
        assert!(std::sync::Arc::ptr_eq(
            window.page.entries.last().unwrap(),
            published.transcript.entries.last().unwrap(),
        ));
        let mut resident = window;
        resident.statuses.clear();
        let stats = || Method::SessionStatistics {
            session_id: session_id.clone(),
            node_id: Some(session.active_node.clone()),
        };
        let previous = || Method::SessionHistory {
            statistics: false,
            session_id: session_id.clone(),
            node_id: Some(session.active_node.clone()),
            at: rustx_session::reading::ConversationWindowAt::Older {
                before: rustx_transcript::durable::canonical::TranscriptCursor::new(
                    resident.cut.transcript,
                ),
                cut: Some(resident.cut.clone()),
            },
            limit: 1,
        };
        let totals = call(&initial_conn, 6455, stats()).await;
        let MethodResult::SessionStatistics {
            statistics,
            occupancy,
            read_cut,
            ..
        } = &totals
        else {
            panic!("session totals")
        };
        assert_eq!(resident.page.statistics.as_ref(), Some(statistics));
        assert_eq!(&resident.occupancy, occupancy);
        assert_eq!(
            resident.page.source_cut.as_ref(),
            read_cut.source_cut.as_ref()
        );
        let older = call(&initial_conn, 6456, previous()).await;
        initial_conn.close();
        f.manager.unload(&id).await.unwrap();

        let connection = std::sync::Arc::new(AppServerConnection::new(f.host.clone()));
        initialize(&connection).await;
        let probe = f.manager.probe(&id);
        let compositions_before_cold = probe.compositions.load(std::sync::atomic::Ordering::SeqCst);
        let MethodResult::SessionHistory { window, .. } = call(&connection, 6454, latest()).await
        else {
            panic!("cold history")
        };
        assert_eq!(window, resident);
        assert_eq!(call(&connection, 6457, stats()).await, totals);
        assert_eq!(call(&connection, 6458, previous()).await, older);

        let verify_all_reads =
            |state_label: &'static str,
             conn: std::sync::Arc<AppServerConnection>,
             cut: crate::observation::cut::ViewSources| {
                let session_id = session_id.clone();
                let request_id = request_id.clone();
                let detail_domain = initial_detail.domain.clone();
                let messages_domain = messages_domain.clone();
                let content_ref = content_ref.clone();
                let original_text = original_text.clone();
                async move {
                    let MethodResult::SessionTraceHistoryDetail { page, .. } = call(
                        &conn,
                        6500,
                        Method::SessionTraceHistoryDetail {
                            session_id: session_id.clone(),
                            node_id: None,
                            record_id: request_id,
                        },
                    )
                    .await
                    else {
                        panic!("{state_label}: SessionTraceHistoryDetail");
                    };
                    assert_eq!(page.total, 1);

                    let MethodResult::CheckpointPage { page: msgs } = call(
                        &conn,
                        6501,
                        Method::SessionTracePage {
                            session_id: session_id.clone(),
                            node_id: None,
                            cut: cut.clone(),
                            domain: messages_domain,
                            offset: 0,
                            limit: 32,
                        },
                    )
                    .await
                    else {
                        panic!("{state_label}: SessionTracePage");
                    };
                    assert_eq!(msgs.read_cut, cut);

                    let MethodResult::CheckpointValueChunk { chunk } = call(
                        &conn,
                        6502,
                        Method::SessionTraceValueRead {
                            session_id: session_id.clone(),
                            node_id: None,
                            cut: cut.clone(),
                            domain: detail_domain,
                            item_offset: 0,
                            path: Vec::new(),
                            offset: 0,
                            max_bytes: 1024,
                        },
                    )
                    .await
                    else {
                        panic!("{state_label}: SessionTraceValueRead");
                    };
                    assert_eq!(chunk.cut, cut);
                    assert!(chunk.readable_end > 0);

                    let MethodResult::ContentChunk { chunk: content } = call(
                        &conn,
                        6503,
                        Method::SessionTraceContentRead {
                            session_id,
                            node_id: None,
                            cut,
                            content_ref,
                            offset: 0,
                            max_bytes: 64,
                        },
                    )
                    .await
                    else {
                        panic!("{state_label}: SessionTraceContentRead");
                    };
                    let prefix = base64::engine::general_purpose::STANDARD
                        .decode(content.data_base64)
                        .unwrap();
                    assert_eq!(prefix, &original_text.as_bytes()[..64]);
                }
            };

        assert!(matches!(
            call(&connection, 6499, read()).await,
            MethodResult::Session {
                idle_history_generation: Some(_),
                ..
            }
        ));
        verify_all_reads("unloaded/cold", connection.clone(), cold_cut.clone()).await;
        verify_all_reads("unloaded/live", connection.clone(), live_cut.clone()).await;
        assert_eq!(
            probe.compositions.load(std::sync::atomic::Ordering::SeqCst),
            compositions_before_cold,
            "durable Trace reads must never activate a closed session"
        );
        assert_eq!(connection.attachment_counts(), (0, 0));

        probe.before_compose.arm();
        let worker = connection.clone();
        let loading_session = session.clone();
        let attaching =
            tokio::spawn(async move { attach_session(&worker, &loading_session).await });
        probe.before_compose.entered().await;
        assert!(matches!(
            call(&connection, 6498, read()).await,
            MethodResult::Session {
                idle_history_generation: None,
                ..
            }
        ));
        verify_all_reads("loading/cold", connection.clone(), cold_cut.clone()).await;
        verify_all_reads("loading/live", connection.clone(), live_cut.clone()).await;
        assert!(!attaching.is_finished());

        probe.before_compose.release();
        let _target = attaching.await.unwrap();
        verify_all_reads("loaded/cold", connection.clone(), cold_cut.clone()).await;
        verify_all_reads("loaded/live", connection.clone(), live_cut.clone()).await;

        connection.close();
        f.manager.unload(&id).await.unwrap();
        let reloaded = std::sync::Arc::new(AppServerConnection::new(f.host.clone()));
        initialize(&reloaded).await;
        let _reloaded_target = attach_session(&reloaded, &session).await;
        verify_all_reads("reloaded/cold", reloaded.clone(), cold_cut).await;
        verify_all_reads("reloaded/live", reloaded.clone(), live_cut).await;

        reloaded.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_trace_security_and_integrity_bounds() {
    bounded(async {
        let f = Fixture::with_session_count(None, 2).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let session_id = f.sessions[0].id.clone();
        let target = attach(&connection, &f, 0).await;
        call(
            &connection,
            6600,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: vec![crate::app_server::protocol::UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: "bounds check".into(),
                    },
                )],
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        let MethodResult::SessionTraceHistory { page: history, .. } = call(
            &connection,
            6601,
            Method::SessionTraceHistory {
                session_id: session_id.clone(),
                node_id: None,
                before: None,
                limit: 32,
            },
        )
        .await
        else {
            panic!("trace history");
        };
        let record = history
            .records
            .iter()
            .find(|r| r.kind == crate::observation::trace::TraceKind::Request)
            .expect("request record");
        let MethodResult::SessionTraceHistoryDetail { page: detail, .. } = call(
            &connection,
            6602,
            Method::SessionTraceHistoryDetail {
                session_id: session_id.clone(),
                node_id: None,
                record_id: record.id.clone(),
            },
        )
        .await
        else {
            panic!("detail");
        };
        let valid_cut = detail.read_cut.clone();
        let detail_domain = detail.domain.clone();

        let page_with = |cut: crate::observation::cut::ViewSources| Method::SessionTracePage {
            session_id: session_id.clone(),
            node_id: None,
            cut,
            domain: detail_domain.clone(),
            offset: 0,
            limit: 32,
        };

        let mut mixed = valid_cut.clone();
        mixed.source_cut.as_mut().unwrap().read.through = 0;
        assert_eq!(
            rejected(&connection, page_with(mixed)).await,
            ErrorData::ReadCutExpired
        );

        let mut foreign = valid_cut.clone();
        foreign.conversation_id = f.sessions[1].active_conversation_id.clone();
        assert_eq!(
            rejected(&connection, page_with(foreign)).await,
            ErrorData::ReadCutExpired
        );

        let mut future_journal = valid_cut.clone();
        future_journal.through += 100;
        future_journal.source_cut.as_mut().unwrap().read.journal += 100;
        assert_eq!(
            rejected(&connection, page_with(future_journal)).await,
            ErrorData::ReadCutExpired
        );

        let mut future_ledger = valid_cut.clone();
        future_ledger.source_cut.as_mut().unwrap().ledger_through += 10;
        future_ledger
            .source_cut
            .as_mut()
            .unwrap()
            .read
            .ledger_through += 10;
        assert_eq!(
            rejected(&connection, page_with(future_ledger)).await,
            ErrorData::ReadCutExpired
        );

        let mut future_mutation = valid_cut.clone();
        future_mutation
            .source_cut
            .as_mut()
            .unwrap()
            .read
            .mutation_revision += 1;
        assert_eq!(
            rejected(&connection, page_with(future_mutation)).await,
            ErrorData::ReadCutExpired
        );

        let mut wrong_activation = valid_cut.clone();
        wrong_activation.activation_id = Some(crate::runtime::identity::SubagentId::new(
            "sub_01900000-0000-7000-8000-000000000001",
        ));
        assert_eq!(
            rejected(&connection, page_with(wrong_activation)).await,
            ErrorData::ReadCutExpired
        );

        let mut tampered_inherited = valid_cut.clone();
        tampered_inherited
            .source_cut
            .as_mut()
            .unwrap()
            .inherited_through = rustx_transcript::durable::canonical::TranscriptCursor::new(99);
        assert_eq!(
            rejected(&connection, page_with(tampered_inherited)).await,
            ErrorData::ReadCutExpired
        );

        let mut tampered_provenance = valid_cut.clone();
        tampered_provenance
            .source_cut
            .as_mut()
            .unwrap()
            .ledger_through += 1;
        assert_eq!(
            rejected(&connection, page_with(tampered_provenance)).await,
            ErrorData::ReadCutExpired
        );

        let missing_session = crate::local_runtime::session::SessionId::new(
            "ses_00000000-0000-7000-8000-000000006689",
        );
        assert!(matches!(
            rejected(
                &connection,
                Method::SessionTraceHistoryDetail {
                    session_id: missing_session.clone(),
                    node_id: None,
                    record_id: record.id.clone(),
                }
            )
            .await,
            ErrorData::UnknownSession { session_id } if session_id == missing_session
        ));

        let missing_node = crate::local_runtime::session::SessionNodeId::new(
            "node_00000000-0000-7000-8000-000000006689",
        );
        assert!(matches!(
            rejected(
                &connection,
                Method::SessionTraceHistoryDetail {
                    session_id: session_id.clone(),
                    node_id: Some(missing_node.clone()),
                    record_id: record.id.clone(),
                }
            )
            .await,
            ErrorData::UnknownNode { node_id, .. } if node_id == missing_node
        ));

        let missing_content = rustx_observation::content::ContentRef {
            conversation_id: valid_cut.conversation_id.clone(),
            representation: rustx_observation::content::ContentRepresentation::Utf8Text,
            content_revision: 1,
            readable_end: 10,
            source: rustx_observation::content::ContentSource::CanonicalMessageBlock {
                component: rustx_observation::content::CanonicalContentComponent::Payload,
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: crate::runtime::identity::MessageId::new("absent-message-id"),
                },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            },
        };
        assert_eq!(
            rejected(
                &connection,
                Method::SessionTraceContentRead {
                    session_id: session_id.clone(),
                    node_id: None,
                    cut: valid_cut.clone(),
                    content_ref: missing_content,
                    offset: 0,
                    max_bytes: 64,
                }
            )
            .await,
            ErrorData::ContentSourceUnavailable
        );

        let future_config_content =
            rustx_observation::content::ContentRef::configuration_instructions(
                valid_cut.conversation_id.clone(),
                valid_cut.through + 50,
                10,
            );
        assert_eq!(
            rejected(
                &connection,
                Method::SessionTraceContentRead {
                    session_id,
                    node_id: None,
                    cut: valid_cut,
                    content_ref: future_config_content,
                    offset: 0,
                    max_bytes: 64,
                }
            )
            .await,
            ErrorData::ContentSourceUnavailable
        );

        f.gates[0].release();
        connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forked_lineage_ancestor_and_local_suffix_remain_readable_after_turns_on_both() {
    bounded(async {
        use crate::local_runtime::session::LineageSide;
        use crate::runtime::identity::{AttemptId, ConversationId, EventId, MessageId};
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_session::Session;
        use rustx_transcript::message::content::TextBlock;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock,
            UserContentBlock, UserSource,
        };
        use rustx_transcript::model::finish::ModelFinishReason;

        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let source_access = controller.acquire_session(&source.id, None).await.unwrap();
        let source_store = Session::open(
            source.active_conversation_id.clone(),
            &source_access.database_path,
        )
        .unwrap();

        let commit_turn = |store: &Session,
                           conversation_id: &ConversationId,
                           user_id: &str,
                           assistant_id: &str,
                           attempt: &str| {
            let make_event = |kind| RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: EventId::new(format!(
                    "fork-lineage-{attempt}-{}",
                    store.presentation_frontier().unwrap() + 1
                )),
                sequence: 0,
                conversation_id: conversation_id.clone(),
                attempt_id: Some(AttemptId::new(attempt)),
                turn_id: None,
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                event: kind,
            };
            let accepted = store
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: Some(MessageId::new(user_id)),
                    source: UserSource::Human,
                    kind: InboundKind::Message,
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: format!("prompt for {attempt}"),
                    })],
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                    correlation: None,
                })
                .unwrap();
            store
                .append_fixture_event(make_event(RuntimeEvent::AttemptStarted {
                    attempt_id: AttemptId::new(attempt),
                }))
                .unwrap();
            store
                .adopt_pending_batch(accepted.sequence, Some(AttemptId::new(attempt)))
                .unwrap();
            crate::session_view::response::tests::request(store, attempt, 0, None);
            store
                .append_canonical_with_event(
                    &MessageBlock::Assistant(AssistantMessageBlock {
                        aborted: false,
                        id: MessageId::new(assistant_id),
                        content: vec![AssistantContentBlock::Text(TextBlock {
                            text: format!("reply for {attempt}"),
                        })],
                    }),
                    make_event(RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new(assistant_id),
                    }),
                )
                .unwrap();
            store
                .append_fixture_event(make_event(RuntimeEvent::AttemptCompleted {
                    attempt_id: AttemptId::new(attempt),
                    finish_reason: ModelFinishReason::Stop,
                }))
                .unwrap();
        };

        commit_turn(
            &source_store,
            &source.active_conversation_id,
            "fork-user-a",
            "fork-assistant-a",
            "turn-a",
        );
        let fork_revision = source_store
            .message_append_revision(&MessageId::new("fork-assistant-a"))
            .unwrap()
            .unwrap();
        drop(source_access);

        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition {
            session: forked, ..
        } = call(
            &connection,
            6700,
            Method::SessionFork {
                numbered_title: false,
                correlation: uuid::Uuid::new_v4().to_string(),
                session_id: source.id.clone(),
                node_id: Some(source.active_node.clone()),
                surface_revision: fork_revision,
                boundary: CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("fork-assistant-a"),
                },
                side: LineageSide::After,
            },
        )
        .await
        else {
            panic!("session fork");
        };

        let fork_access = controller
            .acquire_session(&forked.id, Some(&forked.active_node))
            .await
            .unwrap();
        let fork_store = Session::open_bound_existing(
            forked.active_conversation_id.clone(),
            &fork_access.database_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();

        commit_turn(
            &fork_store,
            &forked.active_conversation_id,
            "fork-user-b",
            "fork-assistant-b",
            "turn-b",
        );
        commit_turn(
            &source_store,
            &source.active_conversation_id,
            "fork-user-c",
            "fork-assistant-c",
            "turn-c",
        );

        let MethodResult::SessionTraceHistory {
            page: local_page, ..
        } = call(
            &connection,
            6701,
            Method::SessionTraceHistory {
                session_id: forked.id.clone(),
                node_id: Some(forked.active_node.clone()),
                before: None,
                limit: 32,
            },
        )
        .await
        else {
            panic!("fork trace history");
        };
        let local_request = local_page
            .records
            .iter()
            .find(|r| {
                r.kind == crate::observation::trace::TraceKind::Request
                    && !local_page.record_cuts.contains_key(&r.id)
            })
            .expect("local fork suffix request")
            .clone();
        let ancestor_cursor = local_page
            .next_cursor
            .clone()
            .expect("fork trace must paginate into ancestor lineage segment");
        let MethodResult::SessionTraceHistory {
            page: ancestor_page,
            ..
        } = call(
            &connection,
            6702,
            Method::SessionTraceHistory {
                session_id: forked.id.clone(),
                node_id: Some(forked.active_node.clone()),
                before: Some(ancestor_cursor),
                limit: 32,
            },
        )
        .await
        else {
            panic!("ancestor lineage page");
        };
        let ancestor_request = ancestor_page
            .records
            .iter()
            .find(|r| {
                r.kind == crate::observation::trace::TraceKind::Request
                    && ancestor_page.record_cuts.contains_key(&r.id)
            })
            .expect("inherited ancestor request")
            .clone();

        let MethodResult::SessionTraceHistoryDetail {
            page: ancestor_detail_before,
            ..
        } = call(
            &connection,
            6702,
            Method::SessionTraceHistoryDetail {
                session_id: forked.id.clone(),
                node_id: Some(forked.active_node.clone()),
                record_id: ancestor_request.id.clone(),
            },
        )
        .await
        else {
            panic!("ancestor detail");
        };
        let MethodResult::SessionTraceHistoryDetail {
            page: local_detail_before,
            ..
        } = call(
            &connection,
            6703,
            Method::SessionTraceHistoryDetail {
                session_id: forked.id.clone(),
                node_id: Some(forked.active_node.clone()),
                record_id: local_request.id.clone(),
            },
        )
        .await
        else {
            panic!("local detail");
        };

        commit_turn(
            &source_store,
            &source.active_conversation_id,
            "fork-user-d",
            "fork-assistant-d",
            "turn-d",
        );
        commit_turn(
            &fork_store,
            &forked.active_conversation_id,
            "fork-user-e",
            "fork-assistant-e",
            "turn-e",
        );

        for (label, before, record_id) in [
            ("ancestor", &ancestor_detail_before, &ancestor_request.id),
            ("local", &local_detail_before, &local_request.id),
        ] {
            let MethodResult::SessionTraceHistoryDetail { page: fresh, .. } = call(
                &connection,
                6710,
                Method::SessionTraceHistoryDetail {
                    session_id: forked.id.clone(),
                    node_id: Some(forked.active_node.clone()),
                    record_id: record_id.clone(),
                },
            )
            .await
            else {
                panic!("{label}: fresh detail after turns on both");
            };
            assert_eq!(fresh.items, before.items);

            let MethodResult::CheckpointPage { page: held_page } = call(
                &connection,
                6711,
                Method::SessionTracePage {
                    session_id: forked.id.clone(),
                    node_id: Some(forked.active_node.clone()),
                    cut: before.read_cut.clone(),
                    domain: before.domain.clone(),
                    offset: 0,
                    limit: 32,
                },
            )
            .await
            else {
                panic!("{label}: held cut page after turns on both");
            };
            assert_eq!(held_page.read_cut, before.read_cut);
            assert_eq!(held_page.items, before.items);

            let MethodResult::CheckpointValueChunk { chunk } = call(
                &connection,
                6712,
                Method::SessionTraceValueRead {
                    session_id: forked.id.clone(),
                    node_id: Some(forked.active_node.clone()),
                    cut: before.read_cut.clone(),
                    domain: before.domain.clone(),
                    item_offset: 0,
                    path: Vec::new(),
                    offset: 0,
                    max_bytes: 1024,
                },
            )
            .await
            else {
                panic!("{label}: held cut value read after turns on both");
            };
            assert_eq!(chunk.cut, before.read_cut);
            assert!(chunk.readable_end > 0);
        }

        let mut forged_past_boundary = ancestor_detail_before.read_cut.clone();
        let source_head = source_store.observation_read_cut().unwrap();
        forged_past_boundary.through = source_head.read.journal;
        forged_past_boundary.source_cut = Some(source_head);
        assert_eq!(
            rejected(
                &connection,
                Method::SessionTracePage {
                    session_id: forked.id.clone(),
                    node_id: Some(forked.active_node.clone()),
                    cut: forged_past_boundary,
                    domain: ancestor_detail_before.domain.clone(),
                    offset: 0,
                    limit: 32,
                }
            )
            .await,
            ErrorData::ReadCutExpired
        );

        drop(fork_store);
        drop(fork_access);
        drop(source_store);
        connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_tool_location_resolves_only_the_selected_fork_prefix() {
    bounded(async {
        use crate::local_runtime::session::LineageSide;
        use crate::session_view::trace::TraceToolLocator;
        use rustx_session::Session;
        let fixture = Fixture::with_session_count(None, 1).await;
        let source = &fixture.sessions[0];
        let controller = fixture.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        rustx_session::sqlite::append_completed_turns(&store, 0, 2, true);
        let messages = store.load_canonical().unwrap();
        let closing = messages[3].id().clone();
        let revision = store.message_append_revision(&closing).unwrap().unwrap();
        drop((access, store));

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let locator = |index: usize| TraceToolLocator {
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: messages[index].id().clone(),
                },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            },
            call_id: None,
            tool_id: None,
        };
        let MethodResult::TraceToolLocation {
            location: Some(local),
        } = call(
            &connection,
            712,
            Method::SessionTraceHistoryLocateTool {
                session_id: source.id.clone(),
                node_id: source.active_node.clone(),
                locator: locator(1),
            },
        )
        .await
        else {
            panic!("local execution")
        };
        assert_eq!(local.page.records.last().unwrap().id, local.record_id);

        let MethodResult::SessionTransition { session, .. } = call(
            &connection,
            713,
            Method::SessionFork {
                numbered_title: false,
                correlation: uuid::Uuid::new_v4().to_string(),
                session_id: source.id.clone(),
                node_id: Some(source.active_node.clone()),
                surface_revision: revision,
                boundary: CanonicalContentLocator::ByMessageId {
                    message_id: closing,
                },
                side: LineageSide::After,
            },
        )
        .await
        else {
            panic!("fork")
        };
        let locate = |locator| Method::SessionTraceHistoryLocateTool {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
            locator,
        };
        let MethodResult::TraceToolLocation {
            location: Some(inherited),
        } = call(&connection, 714, locate(locator(1))).await
        else {
            panic!("inherited execution")
        };
        assert_ne!(inherited.record_id, local.record_id);
        let row = inherited.page.records.last().unwrap();
        assert_eq!(row.id, inherited.record_id);
        assert_eq!(row.tool, local.page.records.last().unwrap().tool);
        let cut = &inherited.page.record_cuts[&row.id];
        assert_eq!(cut.conversation_id, session.active_conversation_id);
        assert_eq!(
            cut.source_cut.as_ref().unwrap().read.conversation_id,
            source.active_conversation_id
        );
        let mut wrong = locator(1);
        wrong.call_id = Some(crate::runtime::identity::ToolCallId::new("foreign-call"));
        for (id, invalid) in [(715, locator(5)), (716, wrong)] {
            assert!(matches!(
                call(&connection, id, locate(invalid)).await,
                MethodResult::TraceToolLocation { location: None }
            ));
        }
        connection.close();
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn branch_submission_rejects_retired_or_foreign_sources_before_activation() {
    bounded(async {
        let f = Fixture::new().await;
        let source = &f.sessions[0];
        let foreign = &f.sessions[1];
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let controller = f.manager.session_controller();
        let generation = controller
            .read_session_summary(&source.id)
            .await
            .unwrap()
            .ownership_generation;
        let submit = |node_id, conversation_id, ownership_generation| Method::SessionSubmitBranch {
            target: SessionInputTarget {
                session_id: source.id.clone(),
                node_id,
                conversation_id,
            },
            ownership_generation,
            correlation: "foreign-edit".into(),
            boundary: CanonicalContentLocator::ByLedgerPosition { position: 1 },
            surface_revision: None,
            replacement: Some("replacement".into()),
        };
        let conversation = &source.active_conversation_id;
        let node = &source.active_node;
        assert_eq!(
            rejected(
                &connection,
                submit(node.clone(), conversation.clone(), "0".into())
            )
            .await,
            ErrorData::OperationFailed
        );
        assert_eq!(
            rejected(
                &connection,
                submit(
                    node.clone(),
                    foreign.active_conversation_id.clone(),
                    generation.clone()
                )
            )
            .await,
            ErrorData::InvalidParams
        );
        assert_eq!(
            rejected(
                &connection,
                submit(
                    foreign.active_node.clone(),
                    conversation.clone(),
                    generation
                )
            )
            .await,
            ErrorData::UnknownNode {
                session_id: source.id.clone(),
                node_id: foreign.active_node.clone(),
            }
        );
        assert!(
            controller
                .branch_receipt(&source.id, "foreign-edit")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            controller
                .read_session(&source.id)
                .await
                .unwrap()
                .active_node,
            *node
        );
        assert!(f.manager.is_empty());
        assert_eq!(connection.attachment_counts(), (0, 0));
        connection.close();
        f.close().await;
    })
    .await;
}
