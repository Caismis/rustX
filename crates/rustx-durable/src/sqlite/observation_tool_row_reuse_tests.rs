include!("observation_tool_source_read_tests.rs");

fn complete_tool_row_fixture(store: &SqliteConversationStore) {
    let result = ToolExecutionResult {
        content: vec![rustx_types::tools::types::ToolResultContent::Json {
            value: serde_json::from_str(
                r#"{"integer":18446744073709551615,"minus":-0.0,"order":{"z":1,"a":2}}"#,
            )
            .unwrap(),
        }],
        duration_ms: u64::MAX,
        ..original_success_tool_result()
    };
    complete_tool_row_with_result(store, &result);
}

fn complete_tool_row_with_result(store: &SqliteConversationStore, result: &ToolExecutionResult) {
    store.initialize(&[]).unwrap();
    let attempt = response_start(store, "tool-row-owner");
    let (mut proposal, mut call) = derived_enrichment_proposal();
    call.arguments = serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap();
    let MessageBlock::Assistant(assistant) = &mut proposal else {
        unreachable!()
    };
    assistant.content = vec![AssistantContentBlock::ToolCall(call.clone())];
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "tool-row-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: proposal.id().clone(),
                },
            ),
        )
        .unwrap();
    store
        .append_event(envelope(
            store.conversation_id(),
            "tool-row-started",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
            },
        ))
        .unwrap();
    store
        .append_event(envelope(
            store.conversation_id(),
            "tool-row-settled",
            Some(attempt.clone()),
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                result: result.clone().into(),
            },
        ))
        .unwrap();
    commit_original_tool_result(store, &attempt, &proposal, &call, result);
    response_message(store, &attempt, "tool-row-final");
    response_complete(store, &attempt);
}

fn append_code_mode_proposal(
    store: &SqliteConversationStore,
    attempt: &rustx_types::runtime::identity::AttemptId,
) -> (MessageId, rustx_types::tools::types::ToolCall) {
    let (mut proposal, mut call) = derived_enrichment_proposal();
    call.tool_id = ToolId::new(rustx_types::tools::types::CODE_MODE_TOOL_ID);
    call.name = "codemode".into();
    let MessageBlock::Assistant(assistant) = &mut proposal else {
        unreachable!()
    };
    assistant.content = vec![AssistantContentBlock::ToolCall(call.clone())];
    let message = proposal.id().clone();
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "code-mode-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: message.clone(),
                },
            ),
        )
        .unwrap();
    (message, call)
}

fn append_code_mode_child_history(
    store: &SqliteConversationStore,
    block: ContentBlockIndex,
    cancelled: rustx_types::tools::types::ToolExecutionStatus,
) -> (MessageId, crate::observation::ObservationReadCut) {
    use rustx_types::message::types::ToolCallOccurrenceRef;
    use rustx_types::tools::invocation::{InvocationFact, NativeInvocationFact};
    use rustx_types::tools::types::{ToolExecutionStatus, ToolInvocationId};

    let attempt = response_start(store, "code-mode-owner");
    let (message, call) = append_code_mode_proposal(store, &attempt);
    let record = |id, event| {
        store
            .append_event(envelope(
                store.conversation_id(),
                id,
                Some(attempt.clone()),
                event,
            ))
            .unwrap();
    };
    record(
        "code-mode-start",
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
    );
    let append_child = |id, child_sequence, fact| {
        record(
            id,
            RuntimeEvent::NativeToolInvocation {
                invocation_id: ToolInvocationId::Programmatic {
                    attempt_id: attempt.clone(),
                    parent: ToolCallOccurrenceRef::new(message.clone(), block),
                    child_sequence,
                },
                tool_id: ToolId::new("mcp-demo-lookup"),
                fact,
            },
        );
    };
    let prepared = || NativeInvocationFact::Prepared {
        tool_name: "lookup".into(),
        arguments_digest: "digest".into(),
        arguments: Some(r#"{"query":"needle"}"#.into()),
        display: None,
    };
    append_child("second-prepared", 2, prepared());
    append_child("first-prepared", 1, prepared());
    append_child("first-started", 1, NativeInvocationFact::Started);
    let running = store.observation_read_cut().unwrap();
    append_child(
        "third-cancelled-before-preparation",
        3,
        NativeInvocationFact::Completed {
            status: cancelled,
            result: None,
        },
    );
    append_child(
        "second-control-failed",
        2,
        NativeInvocationFact::Lifecycle {
            fact: InvocationFact::SettlementControlFailed {
                reason: "local process could not be reaped".into(),
            },
        },
    );
    let result = ToolExecutionResult {
        status: ToolExecutionStatus::OutcomeUnknown {
            detail: "remote cancelled after dispatch".into(),
        },
        ..original_success_tool_result()
    };
    append_child(
        "first-outcome-unknown",
        1,
        NativeInvocationFact::Completed {
            status: result.status.clone(),
            result: Some(Box::new(result)),
        },
    );
    record(
        "code-mode-control-failed",
        RuntimeEvent::ToolExecutionSettlementControlFailed {
            tool_call_id: call.id,
            tool_id: call.tool_id,
            reason: "worker shutdown unconfirmed".into(),
        },
    );
    (message, running)
}

#[test]
fn code_mode_child_pages_use_native_occurrences_and_immutable_cuts() {
    use crate::observation::code_mode::CodeModeChildState;
    use rustx_types::observation::content::CanonicalContentLocator;
    use rustx_types::tools::types::{ToolCancellationPhase, ToolExecutionStatus};

    let store = store();
    store.initialize(&[]).unwrap();
    let block = ContentBlockIndex::new(0);
    let cancelled = ToolExecutionStatus::Cancelled {
        reason: CancellationReason::UserRequested,
        phase: ToolCancellationPhase::BeforeStart,
    };
    let (message, running) = append_code_mode_child_history(&store, block, cancelled.clone());
    let complete = store.observation_read_cut().unwrap();
    let locator = CanonicalContentLocator::ByMessageId {
        message_id: message,
    };
    let read = |cut, window| {
        store
            .code_mode_children(cut, &locator, block, window)
            .unwrap()
    };
    assert_eq!(
        read(&running, 0..2).children[0].state,
        CodeModeChildState::Running
    );
    let first = read(&complete, 0..1);
    let second = read(&complete, 1..2);
    assert_eq!(first.total, 3);
    let third = read(&complete, 2..3);
    assert_eq!(third.children[0].sequence, 3);
    assert_eq!(
        third.children[0].state,
        CodeModeChildState::Settled { status: cancelled }
    );
    assert_eq!(read(&running, 0..3).total, 2);
    assert_eq!(
        first.control_failure.as_deref(),
        Some("worker shutdown unconfirmed")
    );
    assert!(read(&running, 0..0).control_failure.is_none());
    assert_eq!(first.children[0].sequence, 1);
    assert_eq!(first.children[0].tool_id.as_str(), "mcp-demo-lookup");
    assert_eq!(
        first.children[0].arguments.as_deref(),
        Some(r#"{"query":"needle"}"#)
    );
    assert!(first.children[0].result.is_some());
    assert!(read(&running, 0..1).children[0].result.is_none());
    assert!(third.children[0].arguments.is_none());
    assert!(
        matches!(&first.children[0].state, CodeModeChildState::Settled { status: ToolExecutionStatus::OutcomeUnknown { detail } } if detail == "remote cancelled after dispatch")
    );
    assert_eq!(second.children[0].sequence, 2);
    assert!(
        matches!(&second.children[0].state, CodeModeChildState::ControlFailed { reason } if reason == "local process could not be reaped")
    );
    assert_eq!(running.ledger_through, complete.ledger_through);
    assert_eq!(
        read(&running, 1..2).children[0].state,
        CodeModeChildState::Prepared
    );
}

#[test]
fn large_child_previews_keep_the_small_committed_result_inline() {
    use crate::observation::code_mode::{CodeModeChild, CodeModeChildState, CodeModeObservation};
    use rustx_types::observation::content::CanonicalContentLocator;

    let store = store();
    let result = ToolExecutionResult {
        content: vec![rustx_types::tools::types::ToolResultContent::Json {
            value: serde_json::json!({"count": 21}),
        }],
        ..original_success_tool_result()
    };
    complete_tool_row_with_result(&store, &result);
    let cut = store.observation_read_cut().unwrap();
    let locator = CanonicalContentLocator::ByMessageId {
        message_id: derived_enrichment_proposal().0.id().clone(),
    };
    let page = store.transcript_tool_headers(&cut, &locator, 0, 1).unwrap();
    let mut header = page.headers[0].clone();
    assert!(!header.committed_result.as_ref().unwrap().result_deferred);
    header.code_mode = Some(CodeModeObservation {
        total: 21,
        children: (1..=20)
            .map(|sequence| CodeModeChild {
                sequence,
                name: "lookup".into(),
                tool_id: ToolId::new("mcp-demo-lookup"),
                arguments: Some("x".repeat(500)),
                result: None,
                display: None,
                state: CodeModeChildState::Running,
                duration_ms: None,
            })
            .collect(),
        control_failure: None,
    });
    let view = crate::observation::tool::foreground(&page, &header).unwrap();
    assert!(!view.committed_result_deferred);
    assert_eq!(view.committed_result.as_ref(), Some(&result));
    let preview = view.code_mode.unwrap();
    assert_eq!(preview.total, 21);
    assert!((1..20).contains(&preview.children.len()));
    assert_eq!(preview.children[0].sequence, 1);
}

#[test]
fn checkpoint_tool_and_result_rows_reuse_current_native_proofs_across_cuts() {
    let store = store();
    complete_tool_row_fixture(&store);
    let cut = store.observation_read_cut().unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap();
    super::super::observation_response::row_work();
    super::super::observation_tools::page_work();
    let first = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(first, expected);
    assert_eq!(first.transcript_rows.len(), 3);
    assert_ne!(
        first.transcript.entries[0].tool_calls,
        [] as [crate::observation::tool::ForegroundToolExecution; 0]
    );
    assert!(matches!(
        &first.transcript.entries[1].item,
        crate::observation::transcript::RuntimeClientTranscriptItem::Message {
            message: MessageBlock::Tool(_)
        }
    ));
    assert_eq!(super::super::observation_response::row_work(), (3, 0));
    assert_eq!(super::super::observation_tools::page_work(), 1);
    response_start(&store, "tool-row-unrelated");
    let current = store.observation_read_cut().unwrap();
    let repeated = store
        .observation_checkpoint_head(&current, current.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(super::super::observation_response::row_work(), (0, 3));
    assert_eq!(
        super::super::observation_tools::page_work(),
        1,
        "current Tool facts still use exactly their original mandatory encoding"
    );
    assert_eq!(
        serde_json::to_vec(&first.transcript.entries).unwrap(),
        serde_json::to_vec(&repeated.transcript.entries).unwrap()
    );
    assert!(
        first
            .transcript_rows
            .iter()
            .zip(&repeated.transcript_rows)
            .all(|(a, b)| a.same_owner(b))
    );
    assert_ne!(
        first.transcript.collections, repeated.transcript.collections,
        "current-cut metadata is not inherited from the row owner"
    );
    let historical = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(historical, first);
    assert!(
        first
            .transcript_rows
            .iter()
            .zip(&historical.transcript_rows)
            .all(|(a, b)| a.same_owner(b))
    );
}

#[test]
fn checkpoint_tool_proof_revalidates_an_owning_message_change() {
    let store = store();
    complete_tool_row_fixture(&store);
    let cut = store.observation_read_cut().unwrap();
    let first = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    // Update the owning raw arguments while keeping the response metadata unchanged.
    assert_eq!(store.lock().unwrap().execute(
        "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json_set(raw_tool_arguments,'$.\"0\"',?1)) WHERE message_ordinal=1",
        [r#"{"b":2,"a":1}"#],
    ).unwrap(), 1);
    super::super::observation_response::cache_work();
    super::super::observation_response::row_work();
    let changed = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        super::super::observation_response::cache_work().0,
        0,
        "the response proof revalidates after a Ledger row change"
    );
    assert_eq!(super::super::observation_response::row_work(), (3, 0));
    assert!(!first.transcript_rows[0].same_owner(&changed.transcript_rows[0]));
    assert_ne!(
        serde_json::to_vec(&first.transcript.entries).unwrap(),
        serde_json::to_vec(&changed.transcript.entries).unwrap()
    );
    assert_eq!(
        changed,
        checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap()
    );
    {
        let connection = store.lock().unwrap();
        connection
            .execute_batch("SAVEPOINT tool_payload_rollback")
            .unwrap();
        assert_eq!(connection.execute("UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json('null')) WHERE message_ordinal=1", []).unwrap(), 1);
        connection
            .execute_batch("ROLLBACK TO tool_payload_rollback; RELEASE tool_payload_rollback")
            .unwrap();
    }
    let restored = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(restored, changed);
    assert_eq!(store.lock().unwrap().execute("UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json('null')) WHERE message_ordinal=1", []).unwrap(), 1);
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap_err();
    let actual = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
}

#[test]
fn checkpoint_tool_proof_rechecks_external_witness_and_result_corruption() {
    for damage in [
        "UPDATE entries SET tool_result_json=x'7b' WHERE message_ordinal=2",
        "UPDATE entries SET observation_witness=x'7b' WHERE observation_kind='tool_execution_completed'",
        "UPDATE entries SET record=json_set(record,'$.message',json(json_set(message_json,'$.content[0].name','changed exact native name'))) WHERE message_ordinal=1",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tool-proof.sqlite");
        let conversation = ConversationId::generate();
        let writer = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        complete_tool_row_fixture(&writer);
        let reader = SqliteConversationStore::open_existing(conversation, &path).unwrap();
        let cut = reader.observation_read_cut().unwrap();
        let original = reader
            .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
            .unwrap();
        assert_eq!(writer.lock().unwrap().execute(damage, []).unwrap(), 1);
        let expected = checkpoint_head_oracle(&reader, &cut, cut.read.journal, 32);
        let actual = reader.observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false);
        match (expected, actual) {
            (Ok(expected), Ok(actual)) => {
                assert_eq!(actual, expected);
                assert_ne!(actual.transcript.entries, original.transcript.entries);
                assert!(!actual.transcript_rows[0].same_owner(&original.transcript_rows[0]));
            }
            (Err(expected), Err(actual)) => assert_eq!(actual.to_string(), expected.to_string()),
            (expected, actual) => {
                panic!("native error order differs for {damage}: {expected:?} vs {actual:?}")
            }
        }
    }
}

#[test]
fn checkpoint_tool_proof_retention_obeys_one_page_byte_budget_and_row_limit() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "bounded-tool-proofs");
    for index in 0..32 {
        let (mut proposal, _) = derived_enrichment_proposal();
        let MessageBlock::Assistant(assistant) = &mut proposal else {
            unreachable!()
        };
        assistant.id = MessageId::new(format!("bounded-proposal-{index}"));
        let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else {
            unreachable!()
        };
        call.id = ToolCallId::new(format!("bounded-call-{index}"));
        store
            .append_canonical_with_event(
                &proposal,
                envelope(
                    store.conversation_id(),
                    &format!("bounded-proposal-commit-{index}"),
                    Some(attempt.clone()),
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: proposal.id().clone(),
                    },
                ),
            )
            .unwrap();
    }
    response_complete(&store, &attempt);
    // The transcript descriptor is the remaining source of retained padding.
    let padding = "p".repeat(13_000);
    assert_eq!(store.lock().unwrap().execute("UPDATE entries SET header_json=CAST(json_set(header_json,'$.source_padding',?1) AS BLOB) WHERE message_ordinal IS NOT NULL", [&padding]).unwrap(), 32);
    let cut = store.observation_read_cut().unwrap();
    let expected = checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap();
    let actual = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual.transcript_rows.len(), 32);
    let (rows, bytes) = store.conn.response.row_retention();
    assert!((1..=32).contains(&rows));
    assert!(bytes <= 786_432);
}

#[test]
fn checkpoint_running_tool_body_reuses_only_body_and_reads_current_process_and_state() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "running-tool-body");
    let (proposal, call) = derived_enrichment_proposal();
    store
        .append_canonical_with_event(
            &proposal,
            envelope(
                store.conversation_id(),
                "running-tool-proposal",
                Some(attempt.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: proposal.id().clone(),
                },
            ),
        )
        .unwrap();
    let first_cut = store.observation_read_cut().unwrap();
    let first = store
        .observation_checkpoint_head(&first_cut, first_cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        store.conn.response.len(),
        0,
        "running facts do not authorize source-read caching"
    );
    response_message(&store, &attempt, "running-tool-second-message");
    let changed_cut = store.observation_read_cut().unwrap();
    let changed = store
        .observation_checkpoint_head(&changed_cut, changed_cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        changed,
        checkpoint_head_oracle(&store, &changed_cut, changed_cut.read.journal, 32).unwrap()
    );
    assert!(first.transcript_rows[0].same_body(&changed.transcript_rows[0]));
    assert!(!first.transcript_rows[0].same_owner(&changed.transcript_rows[0]));
    assert_eq!(
        first.transcript.entries[0]
            .turn_process
            .as_ref()
            .unwrap()
            .message_count,
        1
    );
    assert_eq!(
        changed.transcript.entries[0]
            .turn_process
            .as_ref()
            .unwrap()
            .message_count,
        2
    );
    store
        .append_event(envelope(
            store.conversation_id(),
            "running-tool-started",
            Some(attempt),
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.id,
                tool_id: call.tool_id,
            },
        ))
        .unwrap();
    let running_cut = store.observation_read_cut().unwrap();
    let running = store
        .observation_checkpoint_head(&running_cut, running_cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        running,
        checkpoint_head_oracle(&store, &running_cut, running_cut.read.journal, 32).unwrap()
    );
    assert!(
        !changed.transcript_rows[0].same_body(&running.transcript_rows[0]),
        "Tool state belongs to the body proof, not just response decoration"
    );
    assert_ne!(
        changed.transcript.entries[0].tool_calls,
        running.transcript.entries[0].tool_calls
    );
    let historical = store
        .observation_checkpoint_head(&first_cut, first_cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(historical, first);
    assert_eq!(store.conn.response.len(), 0);
}

#[test]
fn checkpoint_body_proof_rechecks_transactional_source_and_rollback() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "body-rollback");
    response_message(&store, &attempt, "body-rollback-message");
    let cut = store.observation_read_cut().unwrap();
    let original = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        assert_eq!(transaction.execute("UPDATE entries SET header_json=CAST(json_set(header_json,'$.display.content[0].text','provisional different body') AS BLOB) WHERE message_ordinal=1", []).unwrap(), 1);
        let provisional = super::super::observation_checkpoint::read(
            &transaction,
            &store.conn.response,
            store.conversation_id(),
            &cut,
            cut.read.journal,
            32,
        )
        .unwrap();
        assert_ne!(provisional.transcript.entries, original.transcript.entries);
        assert!(!provisional.transcript_rows[0].same_body(&original.transcript_rows[0]));
        transaction.rollback().unwrap();
    }
    let restored = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(restored, original);
    assert_eq!(
        restored,
        checkpoint_head_oracle(&store, &cut, cut.read.journal, 32).unwrap()
    );
    assert_eq!(
        store.conn.response.len(),
        0,
        "body computation reuse grants no provisional response authority"
    );
}

#[test]
fn checkpoint_tool_body_proof_preserves_native_admission_boundary_and_current_metadata() {
    let store = store();
    complete_tool_row_fixture(&store);
    while store.observation_read_cut().unwrap().read.journal < 9 {
        let sequence = store.observation_read_cut().unwrap().read.journal;
        response_start(&store, &format!("tool-boundary-{sequence}"));
    }
    let cut = store.observation_read_cut().unwrap();
    assert_eq!(cut.read.journal, 9);
    let bytes: Vec<u8> = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut header: crate::observation::MessageHeader = serde_json::from_slice(&bytes).unwrap();
    let Some(MessageBlock::Assistant(assistant)) = &mut header.display else {
        unreachable!()
    };
    let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else {
        unreachable!()
    };
    call.arguments["padding"] = serde_json::Value::String(String::new());
    let maximum = 16_384 - serde_json::to_vec(&header).unwrap().len();
    let set_padding = |length: usize| {
        let mut header = header.clone();
        let Some(MessageBlock::Assistant(assistant)) = &mut header.display else {
            unreachable!()
        };
        let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else {
            unreachable!()
        };
        call.arguments["padding"] = serde_json::Value::String("p".repeat(length));
        store
            .lock()
            .unwrap()
            .execute(
                "UPDATE entries SET header_json=?1 WHERE message_ordinal=1",
                [serde_json::to_vec(&header).unwrap()],
            )
            .unwrap();
    };
    // Locate the actual legacy admission boundary, not an assumed byte charge.
    let (mut low, mut high) = (0, maximum + 1);
    while low + 1 < high {
        let middle = usize::midpoint(low, high);
        set_padding(middle);
        let page = store.transcript_header_page(&cut, None, 32).unwrap();
        if page.headers[0].tool_calls.len() == 1 {
            low = middle;
        } else {
            high = middle;
        }
    }
    assert!(low > 0 && low < maximum);
    set_padding(low);
    let first = store
        .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(first.transcript.entries[0].tool_calls.len(), 1);
    response_start(&store, "tool-boundary-ten");
    let next = store.observation_read_cut().unwrap();
    assert_eq!(next.read.journal, 10);
    let changed = store
        .observation_checkpoint_head(&next, next.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        changed,
        checkpoint_head_oracle(&store, &next, next.read.journal, 32).unwrap()
    );
    assert_ne!(first.transcript.collections, changed.transcript.collections);
    if first.transcript.entries[0].tool_calls.len()
        == changed.transcript.entries[0].tool_calls.len()
    {
        assert!(first.transcript_rows[0].same_body(&changed.transcript_rows[0]));
    } else {
        assert!(!first.transcript_rows[0].same_body(&changed.transcript_rows[0]));
    }
    set_padding(low + 1);
    let rejected = store
        .observation_checkpoint_head(&next, next.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(
        rejected,
        checkpoint_head_oracle(&store, &next, next.read.journal, 32).unwrap()
    );
    assert_eq!(
        rejected.transcript.entries[0].tool_calls,
        [] as [crate::observation::tool::ForegroundToolExecution; 0]
    );
    assert!(!first.transcript_rows[0].same_body(&rejected.transcript_rows[0]));
    assert_eq!(first.transcript.entries[0].tool_calls.len(), 1);
}
