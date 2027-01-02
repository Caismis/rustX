use rustx_session::StoreError;
use rustx_session::context_resources::ResourceLimits;
use rustx_session::observation::EnvelopeNativeObservation;
use rustx_session::projection::ProjectionCommitInput;
use rustx_session::projection::ProjectionCommitReceipt;

use rusqlite::params;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, CheckpointId, CompactionOperationId, ConversationId, EventId};
use rustx_identity::{MessageId, RequestId};
use rustx_model::auxiliary::{
    AuxiliaryAttribution, AuxiliaryBusinessSource, AuxiliaryCallOutcome, AuxiliaryCallStart,
    AuxiliaryFingerprint, AuxiliaryInputEvidence, AuxiliaryObservedProviderTerminal,
    AuxiliaryRequestEvidence, AuxiliaryRequestStart, AuxiliaryUsageCompleteness,
};
use rustx_model::context::checkpoint::CheckpointCandidate;
use rustx_model::context::checkpoint::{CheckpointItem, CheckpointMessage, ProjectionActivationId};
use rustx_model::context::resources::{JournalFrontier, LedgerFrontier};
use rustx_model::error::ModelErrorKind;
use rustx_model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, SemanticTransformation,
};
use rustx_model::snapshot::ModelRequestOwner;
use rustx_model::types::ModelUsage;
use rustx_session::Session;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::runtime::types::{TokenMeasurement, TokenMeasurementSource};

fn auxiliary_fingerprint(byte: char) -> AuxiliaryFingerprint {
    AuxiliaryFingerprint::new(byte.to_string().repeat(64)).unwrap()
}

fn start_auxiliary_call(
    store: &Session,
    purpose: AuxiliaryAttribution,
    source: AuxiliaryBusinessSource,
    with_request: bool,
) -> (rustx_identity::AuxiliaryCallId, Option<RequestId>) {
    let call_id = rustx_identity::AuxiliaryCallId::generate();
    if let AuxiliaryBusinessSource::Compaction { operation_id, .. } = &source {
        store
            .append_fixture_event(RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: EventId::new(""),
                sequence: 0,
                conversation_id: store.conversation_id().clone(),
                attempt_id: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
                event: RuntimeEvent::CompactionStarted {
                    operation_id: operation_id.clone(),
                    mode: rustx_events::context::operation::CompactionMode::Blocking,
                },
            })
            .unwrap();
    }
    store
        .commit_auxiliary_call_start(
            &AuxiliaryCallStart {
                call_id: call_id.clone(),
                purpose,
                trigger: AuxiliaryAttribution::new("automatic").unwrap(),
                business_source: source,
                input: AuxiliaryInputEvidence::Historical {
                    cut: store.compaction_resource_cut().unwrap(),
                },
                semantic_input_fingerprint: auxiliary_fingerprint('a'),
                invocation_fingerprint: auxiliary_fingerprint('b'),
                selected_message_ids: Vec::new(),
            },
            chrono::Utc::now(),
        )
        .unwrap();
    let request_id = with_request.then(|| {
        let request_id =
            RequestId::generate_auxiliary(&rustx_identity::SystemUuidV7Generator).unwrap();
        store
            .commit_auxiliary_request_start(
                &AuxiliaryRequestStart {
                    invocation: rustx_model::auxiliary::fixture_invocation_identity(),
                    call_id: call_id.clone(),
                    ordinal: 0,
                    request_id: request_id.clone(),
                    model: "fixture/summary".into(),
                },
                chrono::Utc::now(),
            )
            .unwrap();
        request_id
    });
    (call_id, request_id)
}

fn start_summary_call(
    store: &Session,
    source: AuxiliaryBusinessSource,
    with_request: bool,
) -> (rustx_identity::AuxiliaryCallId, Option<RequestId>) {
    start_auxiliary_call(
        store,
        AuxiliaryAttribution::new("summary").unwrap(),
        source,
        with_request,
    )
}

fn begin_compaction(store: &Session, operation_id: &CompactionOperationId) {
    store
        .append_fixture_event(RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: store.conversation_id().clone(),
            attempt_id: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: RuntimeEvent::CompactionStarted {
                operation_id: operation_id.clone(),
                mode: rustx_events::context::operation::CompactionMode::Blocking,
            },
        })
        .unwrap();
}

fn start_fragment_call(
    store: &Session,
    operation_id: &CompactionOperationId,
    cut: rustx_model::context::resources::ResourceReadCut,
    preceding_call: Option<rustx_model::auxiliary::AuxiliaryCallRef>,
    previous_summary: Option<rustx_model::context::checkpoint::SummaryGenerationRef>,
    source_ranges: Vec<rustx_model::auxiliary::AuxiliarySourceRange>,
    output_strategy: rustx_model::structured::StructuredOutputStrategy,
) -> (crate::runtime::identity::AuxiliaryCallId, RequestId) {
    let call_id = crate::runtime::identity::AuxiliaryCallId::generate();
    store
        .commit_auxiliary_call_start_with_sources(
            &AuxiliaryCallStart {
                call_id: call_id.clone(),
                purpose: AuxiliaryAttribution::new("summary").unwrap(),
                trigger: AuxiliaryAttribution::new("automatic").unwrap(),
                business_source: AuxiliaryBusinessSource::Compaction {
                    operation_id: operation_id.clone(),
                    preceding_call,
                },
                input: AuxiliaryInputEvidence::Compaction {
                    cut,
                    source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(
                        &source_ranges,
                    ),
                    previous_summary,
                    output_strategy,
                },
                semantic_input_fingerprint: auxiliary_fingerprint('a'),
                invocation_fingerprint: auxiliary_fingerprint('b'),
                selected_message_ids: Vec::new(),
            },
            source_ranges.into(),
            chrono::Utc::now(),
        )
        .unwrap();
    let request_id =
        RequestId::generate_auxiliary(&crate::runtime::identity::SystemUuidV7Generator).unwrap();
    store
        .commit_auxiliary_request_start(
            &AuxiliaryRequestStart {
                invocation: rustx_model::auxiliary::fixture_invocation_identity(),
                call_id: call_id.clone(),
                request_id: request_id.clone(),
                ordinal: 0,
                model: "fixture/summary".into(),
            },
            chrono::Utc::now(),
        )
        .unwrap();
    (call_id, request_id)
}

fn preceding(
    reference: &rustx_model::context::checkpoint::SummaryGenerationRef,
) -> rustx_model::auxiliary::AuxiliaryCallRef {
    rustx_model::auxiliary::AuxiliaryCallRef {
        conversation_id: reference.conversation_id.clone(),
        call_id: reference.call_id.clone(),
        through_journal: reference.through_journal,
    }
}

fn settle_summary_call(
    store: &Session,
    call_id: rustx_identity::AuxiliaryCallId,
    request_id: RequestId,
) {
    settle_summary_call_with_outcome(store, call_id, request_id, AuxiliaryCallOutcome::Completed);
}

fn settle_summary_call_with_outcome(
    store: &Session,
    call_id: rustx_identity::AuxiliaryCallId,
    request_id: RequestId,
    outcome: AuxiliaryCallOutcome,
) -> rustx_session::AuxiliarySettlementCommit {
    let usage = ModelUsage {
        input_tokens: Some(40),
        output_tokens: Some(8),
        total_tokens: Some(48),
        details: None,
    };
    let owner = ModelRequestOwner::Auxiliary {
        call_id: call_id.clone(),
        ordinal: store
            .load_auxiliary_request(&request_id, store.auxiliary_audit_cut().unwrap())
            .unwrap()
            .unwrap()
            .ordinal,
    };
    let event = if outcome == AuxiliaryCallOutcome::Completed {
        RuntimeEvent::ModelRequestCompleted {
            owner,
            request_id: request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage: Some(usage.clone()),
            generation: None,
        }
    } else {
        RuntimeEvent::ModelRequestFailed {
            owner,
            request_id: request_id.clone(),
            error: rustx_model::error::ModelError {
                kind: if outcome == AuxiliaryCallOutcome::Cancelled {
                    ModelErrorKind::Cancelled
                } else {
                    ModelErrorKind::NativeFormatUnsupported
                },
                message: "Provider rejected the native structured output format".into(),
                retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
            usage: Some(usage.clone()),
            generation: None,
        }
    };
    let observed_provider_terminal = match &event {
        RuntimeEvent::ModelRequestCompleted { .. } => {
            Some(AuxiliaryObservedProviderTerminal::Completed {
                finish_reason: rustx_model::auxiliary::AuxiliaryFinishReason::Stop,
            })
        }
        RuntimeEvent::ModelRequestFailed { error, .. } => {
            Some(AuxiliaryObservedProviderTerminal::Failed {
                kind: error.kind.clone(),
            })
        }
        _ => unreachable!(),
    };
    let envelope = |event| {
        rustx_session::auxiliary::auxiliary_settlement_envelope(
            store.conversation_id().clone(),
            chrono::Utc::now(),
            event,
        )
        .unwrap()
    };
    let terminal = envelope(event);
    let settled = envelope(RuntimeEvent::AuxiliaryCallSettled {
        call_id,
        outcome,
        request_evidence: Some(AuxiliaryRequestEvidence {
            request_id,
            observed_provider_terminal,
            usage: Some(usage),
            usage_completeness: AuxiliaryUsageCompleteness::Complete,
            remote_execution_uncertainty: false,
        }),
    });
    store
        .commit_auxiliary_request_settlement(terminal, settled)
        .unwrap()
}

fn summary_reference(
    store: &Session,
    call_id: rustx_identity::AuxiliaryCallId,
    through: u64,
) -> rustx_model::context::checkpoint::SummaryGenerationRef {
    rustx_model::context::checkpoint::SummaryGenerationRef {
        conversation_id: store.conversation_id().clone(),
        call_id,
        through_journal: through,
    }
}

fn assert_fresh_receipt_replays_original(
    original: &ProjectionCommitReceipt,
    mut replayed: ProjectionCommitReceipt,
) {
    assert!(original.newly_committed);
    assert!(!replayed.newly_committed);
    replayed.newly_committed = true;
    assert_eq!(&replayed, original);
    assert_eq!(
        serde_json::to_value(&replayed).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert_original_publication_replays(&original.completed, &replayed.completed);
}

fn assert_original_publication_replays(
    original: &RuntimeEventEnvelope,
    replayed: &RuntimeEventEnvelope,
) {
    use rustx_session::observation::NativeObservationTransition;
    let original = original
        .observation
        .native_batch()
        .expect("fresh original publication evidence");
    let replayed = replayed
        .observation
        .native_batch()
        .expect("replayed original publication evidence");
    assert_eq!(original.read_cut, replayed.read_cut);
    assert_eq!(original.trace_total, replayed.trace_total);
    assert_eq!(original.source_unavailable, replayed.source_unavailable);
    assert_eq!(original.journal_range, replayed.journal_range);
    assert_eq!(original.failure, replayed.failure);
    assert_eq!(original.failure_deferred, replayed.failure_deferred);
    assert_eq!(original.failure_readable_end, replayed.failure_readable_end);
    assert_eq!(original.failure_sequence, replayed.failure_sequence);
    assert_eq!(
        original.finish_reason_deferred,
        replayed.finish_reason_deferred
    );
    assert!(original.finish_reason.is_none() && replayed.finish_reason.is_none());
    assert!(original.canonical.is_none() && replayed.canonical.is_none());
    assert!(original.pending.is_none() && replayed.pending.is_none());
    let (
        NativeObservationTransition::Single(original),
        NativeObservationTransition::Single(replayed),
    ) = (&original.transition, &replayed.transition)
    else {
        panic!("original single compaction transition")
    };
    assert_eq!(
        serde_json::to_value(original).unwrap(),
        serde_json::to_value(replayed).unwrap()
    );
}

fn message(n: u64) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(format!("M{n}")),
        content: vec![UserContentBlock::Text(TextBlock {
            text: format!("content {n}"),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}
fn store() -> Session {
    Session::in_memory(ConversationId::generate()).unwrap()
}
fn summary(text: &str) -> CheckpointItem {
    CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
                source: UserSource::Runtime,
                kind: rustx_model::projected::ProjectedUserKind::Message,
                timestamp: None,
            },
            sources: [].into(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: Vec::new(),
        result_call: None,
    }
}
fn candidate(store: &Session, id: &str, mut items: Vec<CheckpointItem>) -> CheckpointCandidate {
    let first: String = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT resolved_message_json FROM canonical_messages ORDER BY message_ordinal LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let source: MessageBlock = serde_json::from_str(&first).unwrap();
    for item in &mut items {
        if let CheckpointMessage::Derived(body) = &mut item.message
            && body.sources.is_empty()
            && body.checkpoint_sources.is_empty()
        {
            body.sources
                .fixture_mut()
                .push(CanonicalMessageRef::of(store.conversation_id(), &source));
        }
    }
    let cut = store.compaction_resource_cut().unwrap();
    CheckpointCandidate {
        prefix_coverage: None,
        checkpoint_id: CheckpointId::new(id),
        expected_head: store
            .projection_head()
            .unwrap()
            .map(|p| p.candidate.checkpoint_id),
        base_frontier: cut.ledger,
        read_cut: cut,
        items: items.try_into().unwrap(),
        summary_metadata: None,
        summary_generation: None,
    }
}
fn commit_input(
    store: &Session,
    operation: &str,
    candidate: CheckpointCandidate,
    signal: &CancellationSignal,
) -> ProjectionCommitInput {
    let operation_id = CompactionOperationId::new(operation);
    ProjectionCommitInput {
        direct: rustx_session::DirectDeclarations::default(),
        code_mode: None,
        prefix_proof: None,
        grant: signal
            .authorize_compaction_commit(operation_id.clone())
            .expect("commit granted"),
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
        timestamp: chrono::Utc::now(),
    }
}

#[test]
fn checkpoint_base_excludes_m96_through_m100_and_only_m101_enters_tail() {
    let store = store();
    let messages: Vec<_> = (1..=100).map(message).collect();
    store.initialize(&messages).unwrap();
    let original = |n: usize| CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(
            store.conversation_id(),
            &messages[n - 1],
        )),
        call_sources: Vec::new(),
        result_call: None,
    };
    let value = candidate(
        &store,
        "P1",
        vec![summary("summary M1–M70"), original(90), original(95)],
    );
    let receipt = store
        .commit_projection(commit_input(
            &store,
            "O1",
            value,
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_eq!(
        receipt.checkpoint.candidate.base_frontier,
        LedgerFrontier(100)
    );
    assert_eq!(
        store.load_canonical().unwrap(),
        messages,
        "projection commits no canonical summary"
    );
    store.append_canonical(&message(101)).unwrap();
    let history = store.projected_history().unwrap();
    let ids: Vec<_> = history
        .messages
        .iter()
        .filter_map(|m| m.canonical_id().map(ToString::to_string))
        .collect();
    assert_eq!(ids, ["M90", "M95", "M101"]);
    assert!(history.messages[0].canonical_id().is_none());
    assert_eq!(history.cut.ledger, LedgerFrontier(101));
    assert_eq!(history.cut.base_frontier, LedgerFrontier(100));
}

#[test]
fn operation_receipts_are_idempotent_conflicting_and_never_rewind_a_newer_head() {
    let store = store();
    store.observe_commits();
    store.initialize(&[message(1)]).unwrap();
    let first = commit_input(
        &store,
        "O1",
        candidate(&store, "P1", vec![summary("first")]),
        &CancellationSignal::new(),
    );
    let receipt = store.commit_projection(first.clone()).unwrap();
    assert_fresh_receipt_replays_original(
        &receipt,
        store.commit_projection(first.clone()).unwrap(),
    );
    let second = store
        .commit_projection(commit_input(
            &store,
            "O2",
            candidate(&store, "P2", vec![summary("second")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_fresh_receipt_replays_original(
        &receipt,
        store.commit_projection(first.clone()).unwrap(),
    );
    assert_eq!(store.projection_head().unwrap().unwrap(), second.checkpoint);
    let mut conflicting = first;
    conflicting.candidate.items = vec![summary("changed candidate")].try_into().unwrap();
    assert!(
        store
            .commit_projection(conflicting)
            .unwrap_err()
            .to_string()
            .contains("different candidate")
    );
    let events = store.read_events(None, 64).unwrap();
    assert_eq!(
        events
            .events
            .iter()
            .filter(|e| matches!(e.event, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        2
    );
}

#[test]
fn checkpoint_reactivation_appends_a_head_and_replays_the_same_operation() {
    let store = store();
    store.observe_commits();
    store.initialize(&[message(1)]).unwrap();
    let signal = CancellationSignal::new();
    let first = store
        .commit_projection(commit_input(
            &store,
            "O1",
            candidate(&store, "P1", vec![summary("first")]),
            &signal,
        ))
        .unwrap();
    store.append_canonical(&message(2)).unwrap();
    let second = store
        .commit_projection(commit_input(
            &store,
            "O2",
            candidate(&store, "P2", vec![summary("second")]),
            &signal,
        ))
        .unwrap();
    let mut reactivation = first.checkpoint.candidate.clone();
    reactivation.expected_head = Some(second.checkpoint.candidate.checkpoint_id.clone());
    let input = commit_input(&store, "O3", reactivation, &signal);
    let third = store.commit_projection(input.clone()).unwrap();
    assert_fresh_receipt_replays_original(&third, store.commit_projection(input).unwrap());
    assert_eq!(third.checkpoint.candidate, first.checkpoint.candidate);
    assert_eq!(third.checkpoint.fingerprint, first.checkpoint.fingerprint);
    assert_eq!(
        third.checkpoint.activation.activation,
        ProjectionActivationId(3)
    );
    assert_eq!(
        store
            .projection_at_journal_cut(second.completed.sequence)
            .unwrap(),
        Some(second.checkpoint.clone()),
    );
    assert_eq!(
        store
            .projection_timeline(ProjectionActivationId(0), 64)
            .unwrap()
            .into_iter()
            .map(|record| record.activation)
            .collect::<Vec<_>>(),
        [
            first.checkpoint.activation,
            second.checkpoint.activation,
            third.checkpoint.activation
        ],
    );
    let history = store.projected_history().unwrap();
    assert_eq!(history.messages.len(), 2);
    assert_eq!(history.messages[1].canonical_id(), Some(message(2).id()));
    let documents: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM documents WHERE kind='checkpoint' AND seq=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(documents, 2);
}

#[test]
fn unrelated_journal_appends_and_post_base_canonical_growth_do_not_stale_a_candidate() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let input = commit_input(
        &store,
        "O1",
        candidate(&store, "P1", vec![summary("one")]),
        &CancellationSignal::new(),
    );
    store
        .append_fixture_event(RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: store.conversation_id().clone(),
            attempt_id: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: RuntimeEvent::CompactionStarted {
                operation_id: input.operation_id.clone(),
                mode: rustx_events::context::operation::CompactionMode::Blocking,
            },
        })
        .unwrap();
    store.append_canonical(&message(2)).unwrap();
    store.commit_projection(input).unwrap();
    let history = store.projected_history().unwrap();
    assert_eq!(history.cut.base_frontier, LedgerFrontier(1));
    assert_eq!(history.messages[1].canonical_id(), Some(message(2).id()));
}

#[test]
fn cancellation_before_grant_prevents_commit_and_after_grant_preserves_authorized_durability() {
    let before = CancellationSignal::new();
    before.cancel();
    assert!(
        before
            .authorize_compaction_commit(CompactionOperationId::new("cancelled"))
            .is_none()
    );
    let store = std::sync::Arc::new(store());
    store.initialize(&[message(1)]).unwrap();
    let signal = CancellationSignal::new();
    let (granted_tx, granted_rx) = std::sync::mpsc::channel();
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let thread = {
        let store = store.clone();
        let signal = signal.clone();
        std::thread::spawn(move || {
            let input = commit_input(
                &store,
                "O1",
                candidate(&store, "P1", vec![summary("authorized")]),
                &signal,
            );
            granted_tx.send(()).unwrap();
            commit_rx.recv().unwrap();
            store.commit_projection(input).unwrap()
        })
    };
    granted_rx.recv().unwrap();
    signal.cancel();
    commit_tx.send(()).unwrap();
    let receipt = thread.join().unwrap();
    assert_eq!(
        store.projection_head().unwrap().unwrap(),
        receipt.checkpoint
    );
    assert!(
        store
            .read_events(None, 64)
            .unwrap()
            .events
            .iter()
            .all(|e| !matches!(e.event, RuntimeEvent::CompactionFailed { .. }))
    );
}

#[test]
fn same_ledger_frontier_retains_both_activation_boundaries() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "O1",
            candidate(&store, "P1", vec![summary("first")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "O2",
            candidate(&store, "P2", vec![summary("second")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let timeline = store
        .projection_timeline(ProjectionActivationId(0), 64)
        .unwrap();
    assert_eq!(timeline.len(), 2);
    assert_eq!(timeline[0].activation.ledger, timeline[1].activation.ledger);
    assert_ne!(
        timeline[0].activation.activation,
        timeline[1].activation.activation
    );
    let first = store
        .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(1))
        .unwrap();
    let second = store
        .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(2))
        .unwrap();
    assert_eq!(
        first
            .projections
            .iter()
            .last()
            .unwrap()
            .unwrap()
            .candidate
            .checkpoint_id,
        CheckpointId::new("P1")
    );
    assert_eq!(
        second
            .projections
            .iter()
            .last()
            .unwrap()
            .unwrap()
            .candidate
            .checkpoint_id,
        CheckpointId::new("P2")
    );
}

#[test]
fn missing_head_content_or_original_dependencies_never_fall_back_to_identity() {
    for missing in ["head", "content", "original"] {
        let store = store();
        let original = message(1);
        store.initialize(std::slice::from_ref(&original)).unwrap();
        let item = CheckpointItem {
            message: CheckpointMessage::Original(CanonicalMessageRef::of(
                store.conversation_id(),
                &original,
            )),
            call_sources: Vec::new(),
            result_call: None,
        };
        store
            .commit_projection(commit_input(
                &store,
                "O1",
                candidate(&store, "P1", vec![item]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        let connection = store.lock().unwrap();
        match missing {
            "head" => {
                connection
                    .execute("UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=1", [])
                    .unwrap();
            }
            "content" => {
                connection
                    .execute("UPDATE documents SET content=json_set(content,'$.candidate',json('{}')) WHERE kind='checkpoint' AND seq=1", [])
                    .unwrap();
            }
            _ => {
                connection
                    .execute(
                        "UPDATE entries SET record=json_set(record,'$.message',json('{}'))",
                        [],
                    )
                    .unwrap();
            }
        }
        drop(connection);
        assert!(
            store.projected_history().is_err(),
            "{missing} must fail explicitly"
        );
    }
}

#[test]
fn unknown_commit_outcome_recovers_the_same_operation_without_reexecution() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let input = commit_input(
        &store,
        "O1",
        candidate(&store, "P1", vec![summary("one")]),
        &CancellationSignal::new(),
    );
    store.arm_compaction_fault_script([
        rustx_session::sqlite::CompactionFaultOperation::AfterCommit,
    ]);
    assert!(
        store.commit_projection(input.clone()).is_err(),
        "the transaction committed but its receipt was lost"
    );
    let receipt = store
        .projection_receipt(&input.operation_id, &input.candidate.fingerprint())
        .unwrap()
        .unwrap();
    assert_eq!(store.commit_projection(input).unwrap(), receipt);
    assert_eq!(
        store.projection_head().unwrap().unwrap(),
        receipt.checkpoint
    );
    assert_eq!(store.read_events(None, 64).unwrap().events.len(), 1);
    assert!(matches!(
        store.projected_history().unwrap().messages[0],
        rustx_model::input::ModelInputMessage::Derived(_)
    ));
}

#[test]
fn execution_owner_transition_fences_a_prepared_checkpoint_grant() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let input = commit_input(
        &store,
        "O1",
        candidate(&store, "P1", vec![summary("one")]),
        &CancellationSignal::new(),
    );
    let attempt = AttemptId::new("new-owner");
    store
        .append_fixture_event(RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: store.conversation_id().clone(),
            attempt_id: Some(attempt.clone()),
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        })
        .unwrap();
    assert!(
        store
            .commit_projection(input)
            .unwrap_err()
            .to_string()
            .contains("owner changed")
    );
    assert!(store.projection_head().unwrap().is_none());
    assert_eq!(store.load_canonical().unwrap(), [message(1)]);
}

#[test]
fn activation_ledger_is_commit_time_frontier_and_not_checkpoint_base() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let input = commit_input(
        &store,
        "growth",
        candidate(&store, "before-growth", vec![summary("summary")]),
        &CancellationSignal::new(),
    );
    store.append_canonical(&message(2)).unwrap();
    let committed = store.commit_projection(input).unwrap();
    assert_eq!(
        committed.checkpoint.candidate.base_frontier,
        LedgerFrontier(1)
    );
    assert_eq!(committed.checkpoint.activation.ledger, LedgerFrontier(2));
    let earlier = store
        .read_lineage_cut(rustx_session::working_set::SurfaceRevision::new(1))
        .unwrap();
    assert!(
        earlier.projections.is_empty(),
        "a future activation is legitimately ineligible at the earlier canonical boundary"
    );
    assert!(
        store
            .read_projection_lineage_cut(
                LedgerFrontier(1),
                committed.checkpoint.activation.activation
            )
            .is_err()
    );
    let at = store
        .read_projection_lineage_cut(
            LedgerFrontier(2),
            committed.checkpoint.activation.activation,
        )
        .unwrap();
    assert_eq!(at.projections.len(), 1);
    let history = store.projected_history().unwrap();
    assert_eq!(
        history.messages.iter().last().unwrap().canonical_id(),
        Some(&MessageId::new("M2"))
    );
}

#[test]
fn ordinary_projection_preparation_does_not_hydrate_retired_summary_provenance() {
    let store = store();
    let source = (1..=1000).map(message).collect::<Vec<_>>();
    store.initialize(&source).unwrap();
    let mut derived = summary("bounded immutable summary");
    let CheckpointMessage::Derived(body) = &mut derived.message else {
        unreachable!()
    };
    body.sources = source
        .iter()
        .map(|m| CanonicalMessageRef::of(store.conversation_id(), m))
        .collect();
    let p = candidate(
        &store,
        "bounded",
        vec![
            derived,
            CheckpointItem {
                message: CheckpointMessage::Original(CanonicalMessageRef::of(
                    store.conversation_id(),
                    &source[989],
                )),
                call_sources: vec![],
                result_call: None,
            },
        ],
    );
    store
        .commit_projection(commit_input(
            &store,
            "bounded-op",
            p,
            &CancellationSignal::new(),
        ))
        .unwrap();
    store.append_canonical(&message(1001)).unwrap();
    rustx_session::sqlite::compaction_resources::take_body_decodes();
    let input = store.projected_history().unwrap();
    assert_eq!(input.messages.len(), 3);
    assert_eq!(
        rustx_session::sqlite::compaction_resources::take_body_decodes(),
        2,
        "only the visible Original and post-base Tail are hydrated; 1000 retired provenance facts are scalar integrity reads"
    );
    store.lock().unwrap().execute("UPDATE entries SET record=json_set(record,'$.message',json(replace(message_json,'content 1','corrupt 1'))) WHERE message_id='M1'",[]).unwrap();
    assert!(
        store.projected_history().is_err(),
        "provenance-only corruption still fails closed"
    );
}

#[test]
fn dependency_free_checkpoint_rejects_every_future_resource_cut_atomically() {
    for domain in [
        "ledger",
        "journal",
        "transcript",
        "activation",
        "conversation",
    ] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let mut value = candidate(&store, "P-invalid", vec![summary("detached")]);
        let CheckpointMessage::Derived(body) = &mut value.items.first_mut().unwrap().message else {
            unreachable!()
        };
        body.sources.fixture_mut().clear();
        match domain {
            "ledger" => {
                value.read_cut.ledger = LedgerFrontier(100);
                value.base_frontier = LedgerFrontier(100);
            }
            "journal" => value.read_cut.journal = JournalFrontier(100),
            "transcript" => {
                value.read_cut.transcript =
                    rustx_transcript::durable::canonical::TranscriptCursor::new(100);
            }
            "activation" => value.read_cut.projection_activation = ProjectionActivationId(100),
            _ => value.read_cut.conversation_id = ConversationId::generate(),
        }
        let before = store.compaction_resource_cut().unwrap();
        let error = store
            .commit_projection(commit_input(
                &store,
                "invalid",
                value,
                &CancellationSignal::new(),
            ))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("foreign or future compaction Resource Read Cut"),
            "{domain} must fail at the unconditional cut validator, not the later provenance guard: {error}"
        );
        assert_eq!(store.compaction_resource_cut().unwrap(), before);
        assert!(store.projection_head().unwrap().is_none());
        let counts = projection_authority_counts(&store);
        assert_eq!(&counts[..3], &[0, 0, 0]);
    }
}

#[test]
fn trusted_metadata_sources_stream_across_the_body_working_set() {
    for count in [16, 33] {
        let store = store();
        let messages: Vec<_> = (1..=count)
            .map(|n| {
                let mut m = message(n);
                if let MessageBlock::User(u) = &mut m {
                    u.content = vec![UserContentBlock::Text(TextBlock {
                        text: "x".repeat(512 * 1024),
                    })];
                }
                m
            })
            .collect();
        store.initialize(&messages).unwrap();
        let mut item = summary("bounded metadata");
        let CheckpointMessage::Derived(d) = &mut item.message else {
            unreachable!()
        };
        d.sources = messages
            .iter()
            .map(|m| CanonicalMessageRef::of(store.conversation_id(), m))
            .flat_map(|reference| std::iter::repeat_n(reference, 64))
            .collect();
        assert!(d.sources.is_spooled());
        let mut value = candidate(&store, "metadata", vec![item]);
        value.summary_metadata =
            Some(rustx_transcript::message::types::CompactionSummaryMetadata::empty());
        rustx_session::sqlite::compaction_resources::take_body_decodes();
        let result = store.commit_projection(commit_input(
            &store,
            "metadata",
            value,
            &CancellationSignal::new(),
        ));
        let decoded = rustx_session::sqlite::compaction_resources::take_body_decodes();
        result.unwrap();
        assert_eq!(
            decoded,
            usize::try_from(count).unwrap(),
            "one read per source"
        );
    }
}

#[test]
fn early_lineage_selection_never_hydrates_later_large_checkpoints() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "O1",
            candidate(&store, "P1", vec![summary("early")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    for n in 2..=10 {
        store.append_canonical(&message(n)).unwrap();
        store
            .commit_projection(commit_input(
                &store,
                &format!("O{n}"),
                candidate(
                    &store,
                    &format!("P{n}"),
                    vec![summary(&"x".repeat(2 * 1024 * 1024))],
                ),
                &CancellationSignal::new(),
            ))
            .unwrap();
    }
    take_candidate_decodes();
    let early = store
        .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(1))
        .unwrap();
    assert_eq!(take_candidate_decodes(), 1, "later bodies were not decoded");
    assert_eq!(early.projections.len(), 1);
    assert_eq!(
        early
            .projections
            .iter()
            .next()
            .unwrap()
            .unwrap()
            .candidate
            .checkpoint_id
            .as_str(),
        "P1"
    );
    let selected = store
        .read_projection_lineage_cut(LedgerFrontier(10), ProjectionActivationId(1))
        .unwrap();
    assert_eq!(selected.projections.len(), 1);
    assert_eq!(
        take_candidate_decodes(),
        1,
        "explicit activation excludes later same-cut bodies"
    );
    let cut = store
        .read_message_lineage_cut(
            rustx_session::working_set::SurfaceRevision::new(10),
            &MessageId::new("M2"),
            false,
        )
        .unwrap();
    assert_eq!(cut.projections.len(), 1);
    assert_eq!(
        take_candidate_decodes(),
        1,
        "ordinary Fork selects before hydration"
    );
}

#[test]
fn inherited_metadata_is_verified_without_hydrating_all_parent_bodies() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let mut sources = Vec::new();
    for n in 1..=3 {
        let mut parent = candidate(
            &store,
            &format!("parent-{n}"),
            vec![summary(&"x".repeat(6 * 1024 * 1024))],
        );
        parent.summary_metadata =
            Some(rustx_transcript::message::types::CompactionSummaryMetadata::empty());
        let receipt = store
            .commit_projection(commit_input(
                &store,
                &format!("parent-{n}"),
                parent,
                &CancellationSignal::new(),
            ))
            .unwrap();
        sources.push(rustx_model::projected::CheckpointSourceRef {
            conversation_id: store.conversation_id().clone(),
            checkpoint_id: receipt.checkpoint.candidate.checkpoint_id,
            content_digest: receipt.candidate_fingerprint,
        });
    }
    let mut item = summary("cumulative metadata");
    let CheckpointMessage::Derived(d) = &mut item.message else {
        unreachable!()
    };
    d.checkpoint_sources = sources.into();
    let mut value = candidate(&store, "child", vec![item]);
    value.summary_metadata =
        Some(rustx_transcript::message::types::CompactionSummaryMetadata::empty());
    take_candidate_decodes();
    take_metadata_decodes();
    store
        .commit_projection(commit_input(
            &store,
            "child",
            value,
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_eq!(take_candidate_decodes(), 1, "only CAS reads the head body");
    assert_eq!(
        take_metadata_decodes(),
        3,
        "all parent metadata is verified"
    );
}

#[test]
fn inherited_activation_coordinates_are_validated_before_atomic_installation() {
    let source = store();
    let canonical = vec![message(1)];
    source.initialize(&canonical).unwrap();
    let checkpoint = source
        .commit_projection(commit_input(
            &source,
            "origin",
            candidate(&source, "origin", vec![summary("origin")]),
            &CancellationSignal::new(),
        ))
        .unwrap()
        .checkpoint;
    for defect in ["future", "before_base", "identity", "order"] {
        let destination = Session::in_memory(source.conversation_id().clone()).unwrap();
        let mut inherited = checkpoint.clone();
        inherited.activation.destination_installation =
            Some(rustx_identity::LineageInstallationId::new("installed"));
        match defect {
            "future" => inherited.activation.ledger = LedgerFrontier(2),
            "before_base" => inherited.activation.ledger = LedgerFrontier(0),
            "identity" => inherited.activation.checkpoint_id = CheckpointId::new("foreign"),
            _ => inherited.activation.activation = ProjectionActivationId(2),
        }
        let seed = rustx_session::LineageSeed::history(canonical.clone())
            .with_projections(vec![inherited].try_into().unwrap())
            .unwrap();
        assert!(
            destination.initialize_lineage(&seed).is_err(),
            "accepted inconsistent {defect}"
        );
        assert!(destination.projection_head().unwrap().is_none());
        assert!(
            destination.load_canonical().unwrap().is_empty(),
            "installation rolled back"
        );
    }
}

#[test]
fn historical_read_cut_with_inconsistent_activation_is_rejected_without_dependencies() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "first",
            candidate(&store, "first", vec![summary("first")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let mut second = candidate(&store, "second", vec![summary("second")]);
    second.read_cut.journal = JournalFrontier(0);
    let before = store.compaction_resource_cut().unwrap();
    assert!(
        store
            .commit_projection(commit_input(
                &store,
                "second",
                second,
                &CancellationSignal::new()
            ))
            .is_err()
    );
    assert_eq!(store.compaction_resource_cut().unwrap(), before);
}

#[test]
fn corrupted_eligibility_header_cannot_hide_a_required_historical_projection() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "first",
            candidate(&store, "first", vec![summary("first")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.activation.ledger',100) WHERE context=3 AND record->>'$.activation.activation'=1",
            [],
        )
        .unwrap();
    assert!(
        store
            .read_lineage_cut(rustx_session::working_set::SurfaceRevision::new(1))
            .is_err()
    );
    assert!(
        store
            .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(1))
            .is_err()
    );
}

#[test]
fn original_and_checkpoint_only_candidates_validate_their_cut_before_commit() {
    for checkpoint_only in [false, true] {
        let store = store();
        let original = message(1);
        store.initialize(std::slice::from_ref(&original)).unwrap();
        let first = store
            .commit_projection(commit_input(
                &store,
                "first",
                candidate(&store, "first", vec![summary("first")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        let item = if checkpoint_only {
            let mut item = summary("checkpoint-only");
            let CheckpointMessage::Derived(d) = &mut item.message else {
                unreachable!()
            };
            d.checkpoint_sources
                .fixture_mut()
                .push(rustx_model::projected::CheckpointSourceRef {
                    conversation_id: store.conversation_id().clone(),
                    checkpoint_id: first.checkpoint.candidate.checkpoint_id.clone(),
                    content_digest: first.candidate_fingerprint,
                });
            item
        } else {
            CheckpointItem {
                message: CheckpointMessage::Original(CanonicalMessageRef::of(
                    store.conversation_id(),
                    &original,
                )),
                call_sources: Vec::new(),
                result_call: None,
            }
        };
        let mut value = candidate(&store, "second", vec![item]);
        value.read_cut.ledger = LedgerFrontier(100);
        value.base_frontier = LedgerFrontier(100);
        let before = store.compaction_resource_cut().unwrap();
        assert!(
            store
                .commit_projection(commit_input(
                    &store,
                    "second",
                    value,
                    &CancellationSignal::new()
                ))
                .is_err()
        );
        assert_eq!(store.compaction_resource_cut().unwrap(), before);
        assert_eq!(store.projection_head().unwrap().unwrap(), first.checkpoint);
    }
}

#[test]
fn historical_selection_rejects_missing_eligible_checkpoint_closure() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let first = store
        .commit_projection(commit_input(
            &store,
            "first",
            candidate(&store, "first", vec![summary("first")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let mut item = summary("second");
    let CheckpointMessage::Derived(d) = &mut item.message else {
        unreachable!()
    };
    d.checkpoint_sources
        .fixture_mut()
        .push(rustx_model::projected::CheckpointSourceRef {
            conversation_id: store.conversation_id().clone(),
            checkpoint_id: first.checkpoint.candidate.checkpoint_id,
            content_digest: first.candidate_fingerprint,
        });
    store
        .commit_projection(commit_input(
            &store,
            "second",
            candidate(&store, "second", vec![item]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute("UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=1", [])
        .unwrap();
    assert!(
        store
            .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(2))
            .is_err()
    );
    assert!(
        store
            .read_lineage_cut(rustx_session::working_set::SurfaceRevision::new(1))
            .is_err()
    );
}

#[test]
fn checkpoint_predecessor_must_match_the_head_visible_at_its_read_cut() {
    for defect in ["zero_activation", "wrong_predecessor", "wrong_journal"] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let first = store
            .commit_projection(commit_input(
                &store,
                "O1",
                candidate(&store, "P1", vec![summary("first")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        if defect != "zero_activation" {
            store
                .commit_projection(commit_input(
                    &store,
                    "O2",
                    candidate(&store, "P2", vec![summary("second")]),
                    &CancellationSignal::new(),
                ))
                .unwrap();
        }
        let mut value = candidate(&store, "invalid", vec![summary("dependency-free")]);
        value.read_cut.projection_activation = if defect == "zero_activation" {
            ProjectionActivationId(0)
        } else {
            ProjectionActivationId(1)
        };
        if defect == "wrong_predecessor" {
            value.read_cut.journal = first.checkpoint.activation.origin.completed_journal;
        }
        let before = store.compaction_resource_cut().unwrap();
        let head = store.projection_head().unwrap();
        let counts = || projection_authority_counts(&store);
        let before_counts = counts();
        assert!(
            store
                .commit_projection(commit_input(
                    &store,
                    "invalid",
                    value,
                    &CancellationSignal::new()
                ))
                .is_err(),
            "accepted incoherent {defect}"
        );
        assert_eq!(store.compaction_resource_cut().unwrap(), before);
        assert_eq!(store.projection_head().unwrap(), head);
        assert_eq!(
            counts(),
            before_counts,
            "no partial checkpoint or completion"
        );
    }
}

#[test]
fn historical_head_validation_preserves_growth_same_ledger_and_old_receipts() {
    let store = store();
    store.observe_commits();
    store.initialize(&[message(1)]).unwrap();
    let first_input = commit_input(
        &store,
        "O1",
        candidate(&store, "P1", vec![summary("first")]),
        &CancellationSignal::new(),
    );
    assert_eq!(first_input.candidate.expected_head, None);
    assert_eq!(
        first_input.candidate.read_cut.projection_activation,
        ProjectionActivationId(0)
    );
    store.append_canonical(&message(2)).unwrap();
    let first = store.commit_projection(first_input.clone()).unwrap();
    let second_input = commit_input(
        &store,
        "O2",
        candidate(&store, "P2", vec![summary("second")]),
        &CancellationSignal::new(),
    );
    store
        .append_fixture_event(RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: store.conversation_id().clone(),
            attempt_id: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: RuntimeEvent::CompactionStarted {
                operation_id: CompactionOperationId::new("unrelated"),
                mode: rustx_events::context::operation::CompactionMode::Blocking,
            },
        })
        .unwrap();
    store.append_canonical(&message(3)).unwrap();
    let second = store.commit_projection(second_input).unwrap();
    let third = store
        .commit_projection(commit_input(
            &store,
            "O3",
            candidate(&store, "P3", vec![summary("third")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_eq!(
        second.checkpoint.activation.ledger,
        third.checkpoint.activation.ledger
    );
    assert_ne!(
        second.checkpoint.activation.activation,
        third.checkpoint.activation.activation
    );
    assert_fresh_receipt_replays_original(&first, store.commit_projection(first_input).unwrap());
    assert_eq!(store.projection_head().unwrap().unwrap(), third.checkpoint);
}

#[test]
fn source_free_historical_derived_is_rejected_without_any_durable_mutation() {
    for role in ["user", "assistant", "tool"] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let mut item = summary("invented historical content");
        let CheckpointMessage::Derived(body) = &mut item.message else {
            unreachable!()
        };
        if role == "assistant" {
            body.message = ProjectedMessage::Assistant { content: vec![] };
        } else if role == "tool" {
            body.message = ProjectedMessage::Tool {
                tool_call_id: rustx_identity::ToolCallId::new("absent"),
                tool_id: rustx_identity::ToolId::new("tool-read"),
                result: rustx_transcript::tools::types::ToolExecutionResult {
                    status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
                    content: vec![],
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: vec![],
                    todo_effects: Vec::new(),
                    deliveries: vec![],
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                },
            };
        }
        let counts = || projection_authority_counts(&store);
        let before_counts = counts();
        let before = store.compaction_resource_cut().unwrap();
        let mut value = candidate(&store, "invalid", vec![item]);
        let CheckpointMessage::Derived(body) = &mut value.items.first_mut().unwrap().message else {
            unreachable!()
        };
        body.sources.fixture_mut().clear();
        let error = store
            .commit_projection(commit_input(
                &store,
                "invalid",
                value,
                &CancellationSignal::new(),
            ))
            .unwrap_err();
        assert!(
            error.to_string().contains("immutable provenance"),
            "{error}"
        );
        assert_eq!(counts(), before_counts);
        assert_eq!(store.compaction_resource_cut().unwrap(), before);
        assert!(store.projection_head().unwrap().is_none());
        assert_eq!(store.load_canonical().unwrap(), [message(1)]);
    }
}

#[test]
fn parent_only_and_combined_immutable_provenance_commit_and_recover_receipts() {
    use rustx_model::projected::CheckpointSourceRef;
    let store = store();
    store.observe_commits();
    store.initialize(&[message(1)]).unwrap();
    let first_input = commit_input(
        &store,
        "parent",
        candidate(&store, "parent", vec![summary("first")]),
        &CancellationSignal::new(),
    );
    let first = store.commit_projection(first_input.clone()).unwrap();
    for (id, canonical) in [("parent-only", false), ("combined", true)] {
        let mut next = candidate(&store, id, vec![summary(id)]);
        let CheckpointMessage::Derived(body) = &mut next.items.first_mut().unwrap().message else {
            unreachable!()
        };
        if !canonical {
            body.sources.fixture_mut().clear();
        }
        body.checkpoint_sources
            .fixture_mut()
            .push(CheckpointSourceRef {
                conversation_id: store.conversation_id().clone(),
                checkpoint_id: first.checkpoint.candidate.checkpoint_id.clone(),
                content_digest: first.candidate_fingerprint.clone(),
            });
        let input = commit_input(&store, id, next, &CancellationSignal::new());
        let receipt = store.commit_projection(input.clone()).unwrap();
        assert_fresh_receipt_replays_original(&receipt, store.commit_projection(input).unwrap());
        assert_eq!(store.projected_history().unwrap().messages.len(), 1);
    }
    let newest = store.projection_head().unwrap();
    assert_fresh_receipt_replays_original(&first, store.commit_projection(first_input).unwrap());
    assert_eq!(store.projection_head().unwrap(), newest);
    assert_eq!(store.load_canonical().unwrap(), [message(1)]);
}

#[test]
fn invalid_immutable_derived_provenance_rolls_back_every_durable_authority() {
    use rustx_model::projected::CheckpointSourceRef;
    for kind in [
        "foreign-canonical",
        "missing-canonical",
        "corrupt-canonical",
        "future-canonical",
        "foreign-parent",
        "missing-parent",
        "corrupt-parent",
        "future-parent",
    ] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let mut value = candidate(&store, "child", vec![summary("child")]);
        let old_cut = value.read_cut.clone();
        let parent = store
            .commit_projection(commit_input(
                &store,
                "parent",
                candidate(&store, "parent", vec![summary("parent")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        if kind == "future-canonical" {
            store.append_canonical(&message(2)).unwrap();
        }
        if kind == "future-parent" {
            value.read_cut = old_cut;
            value.expected_head = Some(parent.checkpoint.candidate.checkpoint_id.clone());
        } else {
            value = candidate(&store, "child", vec![summary("child")]);
        }
        let CheckpointMessage::Derived(body) = &mut value.items.first_mut().unwrap().message else {
            unreachable!()
        };
        if kind.ends_with("parent") {
            body.sources.fixture_mut().clear();
            let mut source = CheckpointSourceRef {
                conversation_id: store.conversation_id().clone(),
                checkpoint_id: parent.checkpoint.candidate.checkpoint_id.clone(),
                content_digest: parent.candidate_fingerprint.clone(),
            };
            match kind {
                "foreign-parent" => source.conversation_id = ConversationId::generate(),
                "missing-parent" => source.checkpoint_id = CheckpointId::new("missing"),
                "corrupt-parent" => source.content_digest = "corrupt".into(),
                _ => {}
            }
            body.checkpoint_sources.fixture_mut().push(source);
        } else {
            match kind {
                "foreign-canonical" => {
                    body.sources.fixture_mut()[0].conversation_id = ConversationId::generate();
                }
                "missing-canonical" => {
                    body.sources.fixture_mut()[0].message_id = MessageId::new("missing");
                }
                "corrupt-canonical" => {
                    body.sources.fixture_mut()[0].content_digest = "corrupt".into();
                }
                "future-canonical" => {
                    body.sources.fixture_mut()[0] =
                        CanonicalMessageRef::of(store.conversation_id(), &message(2));
                    value.base_frontier = LedgerFrontier(1);
                }
                _ => unreachable!(),
            }
        }
        let before = (
            projection_authority_counts(&store),
            store.projection_head().unwrap(),
            store.compaction_resource_cut().unwrap(),
            store.load_canonical().unwrap(),
        );
        assert!(
            store
                .commit_projection(commit_input(
                    &store,
                    "invalid",
                    value,
                    &CancellationSignal::new()
                ))
                .is_err(),
            "{kind}"
        );
        assert_eq!(
            (
                projection_authority_counts(&store),
                store.projection_head().unwrap(),
                store.compaction_resource_cut().unwrap(),
                store.load_canonical().unwrap()
            ),
            before,
            "{kind}"
        );
    }
}

fn projection_authority_counts(store: &Session) -> [u64; 4] {
    store
        .lock()
        .unwrap()
        .query_row(
            "SELECT (SELECT count(*) FROM documents WHERE kind='checkpoint')+(SELECT count(*) FROM checkpoint_pages),
                    (SELECT count(*) FROM entries WHERE context=3),
                    (SELECT count(*) FROM entries WHERE event_kind='compaction_completed'),
                    (SELECT count(*) FROM entries WHERE wire_sequence IS NOT NULL)",
            [],
            |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?]),
        )
        .unwrap()
}

#[test]
#[allow(clippy::too_many_lines)]
fn published_history_cut_excludes_future_bodies_before_hydration() {
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &root.path().join("history.sqlite"),
    )
    .unwrap();
    store.initialize(&[message(1)]).unwrap();
    for n in 1..=6 {
        let value = candidate(&store, &format!("P{n}"), vec![summary("history")]);
        store
            .commit_projection(commit_input(
                &store,
                &format!("O{n}"),
                value,
                &CancellationSignal::new(),
            ))
            .unwrap();
    }
    let inherited: Vec<_> = ["P1", "P2"]
        .into_iter()
        .map(|id| {
            let mut checkpoint = store.projection_checkpoint(&CheckpointId::new(id)).unwrap();
            checkpoint.activation.destination_installation = Some(
                rustx_identity::LineageInstallationId::new("destination-installation"),
            );
            checkpoint.candidate.read_cut.journal = JournalFrontier(0);
            checkpoint.candidate.read_cut.transcript =
                rustx_transcript::durable::canonical::TranscriptCursor::new(0);
            checkpoint.fingerprint = checkpoint.candidate.fingerprint();
            checkpoint
        })
        .collect();
    let destination_root = tempfile::tempdir().unwrap();
    let destination = Session::open(
        store.conversation_id().clone(),
        &destination_root.path().join("inherited.sqlite"),
    )
    .unwrap();
    destination
        .initialize_lineage(
            &rustx_session::LineageSeed::history(vec![message(1)])
                .with_projections(inherited.try_into().unwrap())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        crate::session_view::projection_history::page(
            &destination,
            0,
            ProjectionActivationId(0),
            64
        )
        .unwrap()
        .records
        .len(),
        2
    );
    let second = store
        .projection_checkpoint(&CheckpointId::new("P2"))
        .unwrap();
    let cut = second.activation.origin.completed_journal.0;
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE documents SET content=json_set(content,'$.candidate','not-json') WHERE kind='checkpoint' AND seq=1 AND key='P3'",
            [],
        )
        .unwrap();
    store.lock().unwrap().execute("UPDATE documents SET content=json_set(content,'$.candidate',hex(zeroblob(4500000))) WHERE kind='checkpoint' AND seq=1 AND key='P4'", []).unwrap();
    take_candidate_decodes();
    let page =
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(0), 64)
            .unwrap();
    assert_eq!(page.records.len(), 2);
    assert!(page.next_activation.is_none());
    assert_eq!(
        take_candidate_decodes(),
        0,
        "indexed projection views need no candidate bodies"
    );
    let first =
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(0), 1)
            .unwrap();
    assert_eq!(first.records.len(), 1);
    let next = crate::session_view::projection_history::page(
        &store,
        cut,
        first.next_activation.unwrap(),
        1,
    )
    .unwrap();
    assert_eq!(next.records.len(), 1);
    assert!(next.next_activation.is_none());
    take_candidate_decodes();
    assert!(
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(2), 64)
            .unwrap()
            .records
            .is_empty(),
        "a page starting past the published cut reads no ineligible record"
    );
    assert_eq!(
        take_candidate_decodes(),
        0,
        "ineligible records are never decoded"
    );
    store.lock().unwrap().execute("UPDATE documents SET content=json_set(content,'$.candidate',hex(zeroblob(4500000))) WHERE kind='checkpoint' AND seq=1 AND key='P3'", []).unwrap();
    assert_eq!(
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(0), 64)
            .unwrap()
            .records
            .len(),
        2
    );
    assert_eq!(
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(2), 64)
            .unwrap()
            .records,
        [] as [rustx_session::observation::head::LiveProjectionHeadView; 0]
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE documents SET content=json_set(content,'$.candidate','not-json') WHERE kind='checkpoint' AND seq=1 AND key='P1'",
            [],
        )
        .unwrap();
    assert!(
        crate::session_view::projection_history::page(&store, cut, ProjectionActivationId(0), 64)
            .is_err()
    );
    drop(store);
    root.close().unwrap();
    assert_eq!(
        crate::session_view::projection_history::page(
            &destination,
            0,
            ProjectionActivationId(0),
            64
        )
        .unwrap()
        .records
        .len(),
        2
    );
}

#[test]
fn n1_future_activation_payloads_cannot_poison_a_published_history_cut() {
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &root.path().join("activation-history.sqlite"),
    )
    .unwrap();
    store.initialize(&[message(1)]).unwrap();
    let mut cut = 0;
    for n in 1..=4 {
        let receipt = store
            .commit_projection(commit_input(
                &store,
                &format!("O{n}"),
                candidate(&store, &format!("P{n}"), vec![summary("history")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        if n == 2 {
            cut = receipt.checkpoint.activation.origin.completed_journal.0;
        }
    }
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.activation.origin.conversation_id','foreign') WHERE context=3 AND record->>'$.activation.activation'=3",
            [],
        )
        .unwrap();
    store.lock().unwrap().execute(
        "UPDATE entries SET record=json_set(record,'$.activation.oversized',hex(zeroblob(1048576))) WHERE context=3 AND record->>'$.activation.activation'=4", [],
    ).unwrap();
    store.lock().unwrap().execute("UPDATE entries SET record=json_set(record,'$.activation_digest','corrupt-payload-digest') WHERE context=3 AND record->>'$.activation.activation'=3",[]).unwrap();
    take_header_work();
    take_candidate_decodes();
    let first = store
        .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 1)
        .unwrap();
    assert_eq!(first.records[0].activation.checkpoint_id.as_str(), "P1");
    assert_eq!(first.next_activation, Some(ProjectionActivationId(1)));
    let second = store
        .projection_timeline_at_journal_cut(cut, ProjectionActivationId(1), 1)
        .unwrap();
    assert_eq!(second.records[0].activation.checkpoint_id.as_str(), "P2");
    assert_eq!(second.next_activation, None);
    assert_eq!(take_candidate_decodes(), 0);
    assert_eq!(take_header_work().1, 2);
    assert_eq!(
        store
            .projection_at_journal_cut(cut)
            .unwrap()
            .unwrap()
            .candidate
            .checkpoint_id
            .as_str(),
        "P2"
    );
    take_header_work();
    take_candidate_decodes();
    let past_cut = store
        .projection_timeline_at_journal_cut(cut, ProjectionActivationId(2), 1)
        .unwrap();
    assert!(
        past_cut.records.is_empty(),
        "an activation past the published cut is never read"
    );
    assert!(store.projection_head().is_err());
    assert_eq!(take_candidate_decodes(), 0);
    let mut inconsistent = store.compaction_resource_cut().unwrap();
    inconsistent.journal = JournalFrontier(cut);
    take_header_work();
    assert!(
        store
            .compaction_checkpoint_at(
                &inconsistent,
                &CheckpointId::new("P3"),
                ResourceLimits::default()
            )
            .is_err()
    );
    assert_eq!(take_header_work().1, 0);
    assert_eq!(take_candidate_decodes(), 0);
    assert!(
        store
            .projection_checkpoint(&CheckpointId::new("P3"))
            .is_err()
    );
    assert!(
        store
            .projection_timeline_at_journal_cut(
                store.presentation_frontier().unwrap(),
                ProjectionActivationId(0),
                4
            )
            .is_err()
    );
}

fn n1_file_history(count: u64) -> (tempfile::TempDir, Session, u64) {
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &root.path().join("history.sqlite"),
    )
    .unwrap();
    store.initialize(&[message(1)]).unwrap();
    let mut cut = 0;
    for n in 1..=count {
        let receipt = store
            .commit_projection(commit_input(
                &store,
                &format!("O{n}"),
                candidate(&store, &format!("P{n}"), vec![summary("history")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        if n == 2 {
            cut = receipt.checkpoint.activation.origin.completed_journal.0;
        }
    }
    (root, store, cut)
}

#[test]
fn native_history_validates_each_cut_once_across_checkpoint_sources() {
    let mut counts = Vec::new();
    for auxiliary in [false, true] {
        let (_root, store, _) = n1_file_history(1);
        let messages: Vec<_> = (2..=33).map(message).collect();
        let mut items = Vec::new();
        for message in &messages {
            store.append_canonical(message).unwrap();
            items.push(CheckpointItem {
                message: CheckpointMessage::Original(CanonicalMessageRef::of(
                    store.conversation_id(),
                    message,
                )),
                call_sources: Vec::new(),
                result_call: None,
            });
        }
        store
            .commit_projection(commit_input(
                &store,
                "O2",
                candidate(&store, "P2", items),
                &CancellationSignal::new(),
            ))
            .unwrap();
        let expected = store.compaction_resource_cut().unwrap();
        for warm in [false, true] {
            take_header_work();
            take_completion_work();
            let history = if auxiliary {
                let (history, cut) = store.auxiliary_history().unwrap();
                assert_eq!(cut, expected);
                history
            } else {
                store.projected_history().unwrap()
            };
            assert_eq!(history.cut.activation, expected.projection_activation);
            assert_eq!(history.cut.ledger, expected.ledger);
            assert_eq!(history.cut.checkpoint_id.unwrap().as_str(), "P2");
            assert_eq!(history.messages.len(), messages.len());
            for (actual, expected) in history.messages.iter().zip(&messages) {
                assert_eq!(actual.as_canonical().unwrap(), expected);
            }
            let (headers, activations) = take_header_work();
            let (completions, _) = take_completion_work();
            counts.push((auxiliary, warm, headers, completions, activations));
        }
    }
    for &(_, warm, headers, completions, activations) in &counts {
        let (header_limit, completion_limit, activation_limit) =
            if warm { (1, 1, 0) } else { (3, 2, 1) };
        assert!(
            headers <= header_limit
                && completions <= completion_limit
                && activations <= activation_limit,
            "auxiliary, warm, headers, completions, activations: {counts:?}"
        );
    }
}

#[test]
fn native_history_rejects_a_rewound_journal_or_ledger_even_with_warm_pages() {
    for field in ["event_seq", "surface_revision"] {
        let (_root, store, _) = n1_file_history(2);
        store.projected_history().unwrap();
        store
            .lock()
            .unwrap()
            .execute(
                &format!("UPDATE conversations SET record=json_set(record,'$.{field}',0)"),
                [],
            )
            .unwrap();
        assert!(store.projected_history().is_err(), "{field}");
        assert!(store.auxiliary_history().is_err(), "{field}");
    }
}

#[test]
fn n1_header_work_is_bounded_by_the_historical_page_not_future_timeline() {
    let (_root, store, cut) = n1_file_history(4);
    let measured = || {
        take_header_work();
        take_candidate_decodes();
        let page = store
            .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 1)
            .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.next_activation, Some(ProjectionActivationId(1)));
        let work = take_header_work();
        assert_eq!(work.1, 1, "only the requested activation JSON is decoded");
        assert_eq!(take_candidate_decodes(), 0);
        work.0
    };
    let short = measured();
    for n in 5..=132 {
        store
            .commit_projection(commit_input(
                &store,
                &format!("O{n}"),
                candidate(&store, &format!("P{n}"), vec![summary("history")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
    }
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.activation.origin.conversation_id','foreign') WHERE context=3 AND record->>'$.activation.activation'>2",
            [],
        )
        .unwrap();
    assert_eq!(
        measured(),
        short,
        "future growth adds no header validations"
    );
    assert!(
        short <= 8,
        "one page has only constant frontier/header work"
    );
    let plan:String = store.lock().unwrap().query_row(
        concat!("EXPLAIN QUERY PLAN SELECT event_json FROM entries INDEXED BY entries_journal_kind_idx WHERE conversation_id=rustx_conversation_row() AND ","event_kind_key","='compaction_completed'"," AND wire_sequence<=2 ORDER BY wire_sequence DESC LIMIT 1"),[],|r|r.get(3),
    ).unwrap();
    assert!(plan.contains("SEARCH") && plan.contains("entries_journal_kind_idx"));
}

#[test]
fn n1_eligible_payload_and_selector_corruption_fail_without_hiding_predecessors() {
    for defect in [
        "payload",
        "payload_digest",
        "ledger_exclusion",
        "journal_exclusion",
        "journal_inclusion",
        "checkpoint",
        "missing_predecessor",
        "missing_completion",
        "completion_scope",
    ] {
        let (_root, store, cut) = n1_file_history(4);
        let sql = match defect {
            "payload" => {
                "UPDATE entries SET record=json_set(record,'$.activation.origin.conversation_id','foreign') WHERE context=3 AND record->>'$.activation.activation'=1"
            }
            "payload_digest" => {
                "UPDATE entries SET record=json_set(record,'$.activation_digest',printf('%064d',0)) WHERE context=3 AND record->>'$.activation.activation'=1"
            }
            "ledger_exclusion" => {
                "UPDATE entries SET record=json_set(record,'$.activation.ledger',100) WHERE context=3 AND record->>'$.activation.activation'=1"
            }
            "journal_exclusion" => {
                "UPDATE entries SET record=json_set(record,'$.activation.origin.completed_journal',100) WHERE context=3 AND record->>'$.activation.activation'=2"
            }
            "journal_inclusion" => {
                "UPDATE entries SET record=json_set(record,'$.activation.origin.completed_journal',1) WHERE context=3 AND record->>'$.activation.activation'=3"
            }
            "checkpoint" => {
                "UPDATE entries SET record=json_set(record,'$.activation.checkpoint_id','P4') WHERE context=3 AND record->>'$.activation.activation'=1"
            }
            "missing_predecessor" => {
                "UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=1"
            }
            "missing_completion" => "DELETE FROM entries WHERE wire_sequence=2",
            "completion_scope" => {
                "UPDATE entries SET event_json=json_set(event_json,'$.conversation_id','foreign') WHERE wire_sequence=2"
            }
            _ => unreachable!(),
        };
        store.lock().unwrap().execute(sql, []).unwrap();
        assert!(
            store
                .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 2)
                .is_err(),
            "{defect}"
        );
        if defect == "completion_scope" {
            assert!(
                store
                    .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 1)
                    .is_err()
            );
        }
        if defect == "ledger_exclusion" {
            assert!(
                store
                    .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(2))
                    .is_err()
            );
        }
    }
    let (_root, store, cut) = n1_file_history(4);
    let connection = store.lock().unwrap();
    let mut header = eligibility_header(&connection, 2).unwrap();
    header.journal = 100;
    connection.execute("UPDATE entries SET record=json_set(record,'$.activation.origin.completed_journal',100,'$.header_digest',?1) WHERE context=3 AND record->>'$.activation.activation'=2",[header_digest(&header).unwrap()]).unwrap();
    drop(connection);
    assert!(
        store
            .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 1)
            .is_err()
    );
}

#[test]
fn n1_pagination_is_contiguous_exhausted_and_frozen_across_append() {
    let (root, store, cut) = n1_file_history(2);
    let first = store
        .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 1)
        .unwrap();
    assert_eq!(
        first.records[0].activation.activation,
        ProjectionActivationId(1)
    );
    let writer = Session::open(
        store.conversation_id().clone(),
        &root.path().join("history.sqlite"),
    )
    .unwrap();
    writer
        .commit_projection(commit_input(
            &writer,
            "O3",
            candidate(&writer, "P3", vec![summary("later")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let second = store
        .projection_timeline_at_journal_cut(cut, first.next_activation.unwrap(), 1)
        .unwrap();
    assert_eq!(
        second.records[0].activation.activation,
        ProjectionActivationId(2)
    );
    assert_eq!(second.next_activation, None);
    assert_eq!(
        store
            .projection_timeline_at_journal_cut(cut, ProjectionActivationId(1), 1)
            .unwrap()
            .records,
        second.records
    );
    let empty = store
        .projection_timeline_at_journal_cut(cut, ProjectionActivationId(2), 1)
        .unwrap();
    assert_eq!(
        empty.records,
        [] as [rustx_session::projection::ProjectionRecord; 0]
    );
    assert_eq!(empty.next_activation, None);
    let current = store
        .projection_timeline_at_journal_cut(
            store.presentation_frontier().unwrap(),
            ProjectionActivationId(1),
            2,
        )
        .unwrap();
    assert_eq!(
        current
            .records
            .iter()
            .map(|p| p.activation.activation.0)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert_eq!(current.next_activation, None);
    assert!(
        current
            .records
            .iter()
            .all(|p| p.activation.ledger == LedgerFrontier(1))
    );
}

#[test]
fn n1_inherited_j0_boundary_cannot_be_hidden_by_rewritten_selector_metadata() {
    let (source_root, source, _) = n1_file_history(2);
    let selected = source
        .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(2))
        .unwrap();
    let mut inherited = selected
        .projections
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for checkpoint in &mut inherited {
        checkpoint.activation.destination_installation =
            Some(rustx_identity::LineageInstallationId::new("installed"));
        checkpoint.candidate.read_cut.journal = JournalFrontier(0);
        checkpoint.candidate.read_cut.transcript =
            rustx_transcript::durable::canonical::TranscriptCursor::new(0);
        checkpoint.fingerprint = checkpoint.candidate.fingerprint();
    }
    let destination_root = tempfile::tempdir().unwrap();
    let destination = Session::open(
        source.conversation_id().clone(),
        &destination_root.path().join("destination.sqlite"),
    )
    .unwrap();
    destination
        .initialize_lineage(
            &rustx_session::LineageSeed::history(vec![message(1)])
                .with_projections(inherited.try_into().unwrap())
                .unwrap(),
        )
        .unwrap();
    drop(source);
    source_root.close().unwrap();
    let page = destination
        .projection_timeline_at_journal_cut(0, ProjectionActivationId(0), 2)
        .unwrap();
    assert_eq!(page.records.len(), 2);
    assert_eq!(page.next_activation, None);
    assert!(
        page.records
            .iter()
            .all(|p| p.activation.origin.completed_journal.0 > 0)
    );
    let connection = destination.lock().unwrap();
    let mut header = eligibility_header(&connection, 2).unwrap();
    header.journal = 100;
    header.installation = None;
    connection.execute("UPDATE entries SET record=json_set(record,'$.activation.origin.completed_journal',100,'$.activation.destination_installation',NULL,'$.header_digest',?1) WHERE context=3 AND record->>'$.activation.activation'=2",[header_digest(&header).unwrap()]).unwrap();
    drop(connection);
    assert!(
        destination
            .projection_timeline_at_journal_cut(0, ProjectionActivationId(0), 1)
            .is_err()
    );
    assert!(destination.projection_at_journal_cut(0).is_err());
}

#[test]
fn current_head_rejects_stale_missing_and_nonexistent_pointers_without_changing_history() {
    for mutation in [
        "UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=2",
        "UPDATE entries SET record=json_set(record,'$.activation.activation',99) WHERE context=3 AND record->>'$.activation.activation'=2",
    ] {
        let (_root, store, cut) = n1_file_history(2);
        assert_eq!(
            store
                .projection_head()
                .unwrap()
                .unwrap()
                .activation
                .activation
                .0,
            2
        );
        store
            .lock()
            .unwrap()
            .execute_batch(&format!(
                "PRAGMA foreign_keys=OFF; {mutation}; PRAGMA foreign_keys=ON;"
            ))
            .unwrap();
        assert!(
            store
                .projection_timeline_at_journal_cut(cut, ProjectionActivationId(0), 2)
                .is_err(),
            "{mutation}"
        );
        assert!(store.projection_head().is_err(), "{mutation}");
        assert!(store.projected_history().is_err(), "{mutation}");
    }
}

#[test]
fn timeline_header_budget_returns_a_partial_page_without_decoding_bodies() {
    let (_root, store, _) = n1_file_history(2);
    let records = store
        .projection_timeline(ProjectionActivationId(0), 2)
        .unwrap();
    let first = records[0].clone();
    let second = records[1].clone();
    let first_bytes = serde_json::to_vec(&first).unwrap().len();
    let second_bytes = serde_json::to_vec(&second).unwrap().len();
    let connection = store.lock().unwrap();
    take_candidate_decodes();
    let page = timeline_page(
        &connection,
        ProjectionActivationId(0),
        2,
        None,
        first_bytes + second_bytes - 1,
    )
    .unwrap();
    assert_eq!(page, vec![first.clone()]);
    assert_eq!(
        take_candidate_decodes(),
        0,
        "timeline records do not decode candidate bodies"
    );
    assert_eq!(
        timeline_page(
            &connection,
            ProjectionActivationId(1),
            2,
            None,
            second_bytes
        )
        .unwrap(),
        vec![second]
    );
    assert_eq!(
        timeline_page(&connection, ProjectionActivationId(0), 2, None, first_bytes).unwrap(),
        vec![first]
    );
    assert!(
        timeline_page(
            &connection,
            ProjectionActivationId(0),
            2,
            None,
            first_bytes - 1
        )
        .is_err()
    );
    assert_eq!(
        timeline_page(
            &connection,
            ProjectionActivationId(0),
            2,
            None,
            first_bytes + second_bytes
        )
        .unwrap()
        .len(),
        2
    );
    assert_eq!(
        timeline_page(&connection, ProjectionActivationId(2), 2, None, 1).unwrap(),
        [] as [rustx_session::projection::ProjectionRecord; 0]
    );
}

#[test]
fn checkpoint_fingerprints_are_admitted_before_owned_materialization_and_body_decode() {
    for corrupt in [
        "x".repeat(2 * 1024 * 1024),
        "a".repeat(63),
        "z".repeat(64),
        "A".repeat(64),
        format!("{}\0{}", "a".repeat(32), "a".repeat(31)),
        "0".repeat(64),
    ] {
        let (_root, store, _) = n1_file_history(2);
        store.lock().unwrap().execute("UPDATE documents SET content=json_set(content,'$.fingerprint',?1) WHERE kind='checkpoint' AND seq=1 AND key='P2'", [&corrupt]).unwrap();
        FINGERPRINT_MATERIALIZATIONS.with(|n| n.set(0));
        take_candidate_decodes();
        assert!(store.projection_head().is_err());
        let materializations = FINGERPRINT_MATERIALIZATIONS.with(|n| n.replace(0));
        if corrupt.len() != 64
            || !corrupt
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            assert_eq!(
                materializations, 0,
                "invalid digest encoding must not become an owned String"
            );
            assert_eq!(take_candidate_decodes(), 0);
        } else {
            assert_eq!(materializations, 1);
            assert_eq!(
                take_candidate_decodes(),
                1,
                "well-formed but wrong digests need content verification"
            );
        }
    }
    let (_root, store, _) = n1_file_history(2);
    assert!(store.projection_head().unwrap().is_some());
}

#[test]
fn inherited_publication_then_local_commit_has_one_authoritative_current_head() {
    let (source_root, source, _) = n1_file_history(2);
    let mut inherited = source
        .read_projection_lineage_cut(LedgerFrontier(1), ProjectionActivationId(2))
        .unwrap()
        .projections
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for checkpoint in &mut inherited {
        checkpoint.activation.destination_installation =
            Some(rustx_identity::LineageInstallationId::new("installed"));
        checkpoint.candidate.read_cut.journal = JournalFrontier(0);
        checkpoint.candidate.read_cut.transcript =
            rustx_transcript::durable::canonical::TranscriptCursor::new(0);
        checkpoint.fingerprint = checkpoint.candidate.fingerprint();
    }
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        source.conversation_id().clone(),
        &root.path().join("destination.sqlite"),
    )
    .unwrap();
    store
        .initialize_lineage(
            &rustx_session::LineageSeed::history(vec![message(1)])
                .with_projections(inherited.try_into().unwrap())
                .unwrap(),
        )
        .unwrap();
    drop(source);
    source_root.close().unwrap();
    assert_eq!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        2
    );
    let local = store
        .commit_projection(commit_input(
            &store,
            "local",
            candidate(&store, "P3", vec![summary("local")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_eq!(local.checkpoint.activation.activation.0, 3);
    assert_eq!(store.projection_head().unwrap().unwrap(), local.checkpoint);
    assert!(
        local
            .checkpoint
            .activation
            .destination_installation
            .is_none()
    );
    assert_eq!(
        store
            .projection_at_journal_cut(0)
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        2
    );
    store
        .lock()
        .unwrap()
        .execute("UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=3", [])
        .unwrap();
    assert!(store.projection_head().is_err());
    assert_eq!(
        store
            .projection_at_journal_cut(0)
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        2
    );
}

#[test]
fn bounded_record_pages_preserve_same_ledger_order_and_frozen_cut_across_append() {
    let (root, store, cut) = n1_file_history(2);
    let records = store
        .projection_timeline(ProjectionActivationId(0), 2)
        .unwrap();
    let budget = records
        .iter()
        .map(|p| serde_json::to_vec(p).unwrap().len())
        .max()
        .unwrap();
    let selection = Some((
        LedgerFrontier(1),
        JournalFrontier(cut),
        ProjectionActivationId(2),
    ));
    let first = timeline_page(
        &store.lock().unwrap(),
        ProjectionActivationId(0),
        64,
        selection,
        budget,
    )
    .unwrap();
    assert_eq!(first, records[..1]);
    let writer = Session::open(
        store.conversation_id().clone(),
        &root.path().join("history.sqlite"),
    )
    .unwrap();
    writer
        .commit_projection(commit_input(
            &writer,
            "O3",
            candidate(&writer, "P3", vec![summary("later")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let second = timeline_page(
        &store.lock().unwrap(),
        first.last().unwrap().activation.activation,
        64,
        selection,
        budget,
    )
    .unwrap();
    assert_eq!(second, records[1..]);
    assert_eq!(
        timeline_page(
            &store.lock().unwrap(),
            ProjectionActivationId(1),
            64,
            selection,
            budget
        )
        .unwrap(),
        second
    );
    assert_eq!(
        timeline_page(
            &store.lock().unwrap(),
            ProjectionActivationId(2),
            64,
            selection,
            budget
        )
        .unwrap(),
        [] as [rustx_session::projection::ProjectionRecord; 0]
    );
    assert_eq!(
        first
            .into_iter()
            .chain(second)
            .map(|p| p.activation.activation.0)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        3
    );
}

#[test]
fn receipt_and_parent_provenance_fingerprints_share_preallocation_admission() {
    let (_root, store, _) = n1_file_history(2);
    let parent = store
        .projection_checkpoint(&CheckpointId::new("P1"))
        .unwrap();
    let second = store
        .projection_checkpoint(&CheckpointId::new("P2"))
        .unwrap();
    let mut child = candidate(&store, "P3", vec![summary("from parent")]);
    let CheckpointMessage::Derived(body) = &mut child.items.first_mut().unwrap().message else {
        unreachable!()
    };
    body.sources.fixture_mut().clear();
    body.checkpoint_sources
        .fixture_mut()
        .push(rustx_model::projected::CheckpointSourceRef {
            conversation_id: store.conversation_id().clone(),
            checkpoint_id: parent.candidate.checkpoint_id,
            content_digest: parent.fingerprint,
        });
    validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child).unwrap();
    for value in ["f".repeat(2 * 1024 * 1024), "a".repeat(63), "z".repeat(64)] {
        store.lock().unwrap().execute("UPDATE documents SET content=json_set(content,'$.fingerprint',?1) WHERE kind='checkpoint' AND seq=1 AND key='P1'", [&value]).unwrap();
        store
            .lock()
            .unwrap()
            .execute(
                "UPDATE documents SET content=json_set(content,'$.fingerprint',?1) WHERE kind='checkpoint' AND seq=1 AND key='P2'",
                [&value],
            )
            .unwrap();
        FINGERPRINT_MATERIALIZATIONS.with(|n| n.set(0));
        assert!(
            validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child)
                .is_err()
        );
        assert!(
            store
                .projection_receipt(&CompactionOperationId::new("O2"), &second.fingerprint)
                .is_err()
        );
        assert_eq!(FINGERPRINT_MATERIALIZATIONS.with(|n| n.replace(0)), 0);
    }
    store.lock().unwrap().execute("UPDATE entries SET record=json_set(record,'$.activation_digest',hex(zeroblob(1048576))) WHERE context=3 AND event_operation_id='O2'", []).unwrap();
    assert!(
        store
            .projection_receipt(&CompactionOperationId::new("O2"), &second.fingerprint)
            .is_err()
    );
}

#[test]
fn current_head_validation_is_bounded_by_publication_not_timeline_length() {
    let (_root, store, _) = n1_file_history(66);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.activation.origin.conversation_id','foreign') WHERE context=3 AND record->>'$.activation.activation'=1",
            [],
        )
        .unwrap();
    take_header_work();
    take_candidate_decodes();
    assert_eq!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        66
    );
    let (headers, activations) = take_header_work();
    assert!(headers <= 4);
    assert_eq!(activations, 1);
    assert_eq!(take_candidate_decodes(), 1);
    store
        .lock()
        .unwrap()
        .execute("UPDATE entries SET context=0,head=NULL WHERE context=3 AND record->>'$.activation.activation'=66", [])
        .unwrap();
    assert!(store.projection_head().is_err());
    assert_eq!(take_candidate_decodes(), 0);
    assert_eq!(
        take_header_work().1,
        0,
        "the pointer mismatch fails before either candidate body"
    );
}

#[test]
fn summary_generation_dependency_accepts_success_after_resource_capture_and_preserves_old_audit_cut()
 {
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &root.path().join("summary-open-at-cut.sqlite"),
    )
    .unwrap();
    store.initialize(&[message(1)]).unwrap();
    let mut checkpoint = candidate(&store, "summary-open-at-cut", vec![summary("history")]);
    let operation = CompactionOperationId::new("operation:summary-open-at-cut");
    let (call_id, request_id) = start_summary_call(
        &store,
        AuxiliaryBusinessSource::Compaction {
            operation_id: operation.clone(),
            preceding_call: None,
        },
        true,
    );
    let request_id = request_id.unwrap();
    let historical_through = store.auxiliary_audit_cut().unwrap().journal;
    settle_summary_call(&store, call_id.clone(), request_id.clone());
    let through = store.auxiliary_audit_cut().unwrap().journal;
    checkpoint.summary_generation = Some(summary_reference(&store, call_id.clone(), through));
    let mut without_dependency = checkpoint.clone();
    without_dependency.summary_generation = None;
    assert_ne!(
        checkpoint.fingerprint(),
        without_dependency.fingerprint(),
        "the named generation participates in checkpoint identity"
    );
    assert!(
        checkpoint.read_cut.journal.0 <= through,
        "the checkpoint resource cut predates its auxiliary generation"
    );
    let receipt = store
        .commit_projection(ProjectionCommitInput {
            direct: rustx_session::DirectDeclarations::default(),
            code_mode: None,
            prefix_proof: None,
            grant: CancellationSignal::new()
                .authorize_compaction_commit(operation.clone())
                .unwrap(),
            operation_id: operation,
            candidate: checkpoint.clone(),
            owner: store.projection_owner(None).unwrap(),
            tokens_before: TokenMeasurement {
                input_tokens: 100,
                source: TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 10,
            occupancy: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
        })
        .unwrap();
    assert_eq!(
        receipt.checkpoint.candidate.summary_generation,
        checkpoint.summary_generation
    );
    let historical = store
        .load_auxiliary_call(
            &call_id,
            rustx_model::auxiliary::AuxiliaryAuditCut {
                journal: historical_through,
            },
        )
        .unwrap()
        .unwrap();
    assert!(historical.settled_sequence.is_none());
    assert!(historical.outcome.is_none());
    assert_eq!(
        store
            .load_auxiliary_request(
                &request_id,
                rustx_model::auxiliary::AuxiliaryAuditCut {
                    journal: historical_through,
                },
            )
            .unwrap()
            .unwrap()
            .terminal_sequence,
        None
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "One chain proves historic reads and start fencing"
)]
fn compaction_call_audits_use_each_calls_admission_frontier() {
    use rustx_model::auxiliary::{AuxiliaryCallRef, AuxiliarySourceRange, AuxiliarySourceRole};
    use rustx_model::structured::StructuredOutputStrategy;

    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let operation = CompactionOperationId::new("call-admission-frontier");
    begin_compaction(&store, &operation);
    let cut = store.compaction_resource_cut().unwrap();
    let ranges = vec![AuxiliarySourceRange {
        projection_index: 0,
        role: AuxiliarySourceRole::User,
        byte_start: 0,
        byte_end: 1,
    }];
    let (first, first_request) = start_fragment_call(
        &store,
        &operation,
        cut.clone(),
        None,
        None,
        ranges.clone(),
        StructuredOutputStrategy::Prompt,
    );
    let first_open = store.auxiliary_audit_cut().unwrap();
    assert!(
        store
            .load_auxiliary_call(&first, first_open)
            .unwrap()
            .unwrap()
            .outcome
            .is_none()
    );
    settle_summary_call(&store, first.clone(), first_request);
    let first_ref = summary_reference(
        &store,
        first.clone(),
        store.auxiliary_audit_cut().unwrap().journal,
    );
    let (second, second_request) = start_fragment_call(
        &store,
        &operation,
        cut.clone(),
        Some(preceding(&first_ref)),
        None,
        ranges.clone(),
        StructuredOutputStrategy::Prompt,
    );
    let second_open = store.auxiliary_audit_cut().unwrap();

    let mut third = AuxiliaryCallStart {
        call_id: crate::runtime::identity::AuxiliaryCallId::generate(),
        purpose: AuxiliaryAttribution::new("summary").unwrap(),
        trigger: AuxiliaryAttribution::new("automatic").unwrap(),
        business_source: AuxiliaryBusinessSource::Compaction {
            operation_id: operation.clone(),
            preceding_call: Some(preceding(&first_ref)),
        },
        input: AuxiliaryInputEvidence::Compaction {
            cut: cut.clone(),
            source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(&ranges),
            previous_summary: None,
            output_strategy: StructuredOutputStrategy::Prompt,
        },
        semantic_input_fingerprint: auxiliary_fingerprint('a'),
        invocation_fingerprint: auxiliary_fingerprint('b'),
        selected_message_ids: Vec::new(),
    };
    assert!(
        store
            .commit_auxiliary_call_start_with_sources(
                &third,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err(),
        "an older predecessor cannot bypass the latest Call"
    );
    third.business_source = AuxiliaryBusinessSource::Compaction {
        operation_id: operation.clone(),
        preceding_call: Some(AuxiliaryCallRef {
            conversation_id: store.conversation_id().clone(),
            call_id: second.clone(),
            through_journal: second_open.journal,
        }),
    };
    assert!(
        store
            .commit_auxiliary_call_start_with_sources(
                &third,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err(),
        "an unsettled latest Call cannot authorize the next start"
    );
    settle_summary_call(&store, second.clone(), second_request);
    let second_ref = summary_reference(
        &store,
        second.clone(),
        store.auxiliary_audit_cut().unwrap().journal,
    );
    let mut future = preceding(&second_ref);
    future.through_journal += 1;
    third.business_source = AuxiliaryBusinessSource::Compaction {
        operation_id: operation.clone(),
        preceding_call: Some(future),
    };
    assert!(
        store
            .commit_auxiliary_call_start_with_sources(
                &third,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err(),
        "a future predecessor cut cannot authorize a start"
    );
    third.business_source = AuxiliaryBusinessSource::Compaction {
        operation_id: operation,
        preceding_call: Some(preceding(&second_ref)),
    };
    store
        .commit_auxiliary_call_start_with_sources(&third, ranges.clone().into(), chrono::Utc::now())
        .unwrap();
    let latest = store.auxiliary_audit_cut().unwrap();
    for (call, historic) in [(first, first_open), (second, second_open)] {
        assert!(
            store
                .load_auxiliary_call(&call, historic)
                .unwrap()
                .unwrap()
                .outcome
                .is_none()
        );
        assert_eq!(
            store
                .load_auxiliary_call(&call, latest)
                .unwrap()
                .unwrap()
                .outcome,
            Some(AuxiliaryCallOutcome::Completed)
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn rolling_compaction_lineage_survives_fork_and_rejects_invalid_prior_authority() {
    use rustx_model::auxiliary::{AuxiliarySourceRange, AuxiliarySourceRole};
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let source = Session::open(ConversationId::generate(), &source_path).unwrap();
    let canonical = vec![message(1)];
    source.initialize(&canonical).unwrap();
    let mut checkpoint = candidate(&source, "rolling", vec![summary("final")]);
    let operation = CompactionOperationId::new("rolling-operation");
    let (first, request) = start_summary_call(
        &source,
        AuxiliaryBusinessSource::Compaction {
            operation_id: operation.clone(),
            preceding_call: None,
        },
        true,
    );
    let incomplete_through = source.auxiliary_audit_cut().unwrap().journal;
    settle_summary_call(&source, first.clone(), request.unwrap());
    let previous = summary_reference(
        &source,
        first,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    let next = crate::runtime::identity::AuxiliaryCallId::generate();
    let ranges = vec![AuxiliarySourceRange {
        projection_index: 0,
        role: AuxiliarySourceRole::User,
        byte_start: 0,
        byte_end: 1,
    }];
    let start = AuxiliaryCallStart {
        call_id: next.clone(),
        purpose: AuxiliaryAttribution::new("summary").unwrap(),
        trigger: AuxiliaryAttribution::new("automatic").unwrap(),
        business_source: AuxiliaryBusinessSource::Compaction {
            operation_id: operation.clone(),
            preceding_call: Some(rustx_model::auxiliary::AuxiliaryCallRef {
                conversation_id: previous.conversation_id.clone(),
                call_id: previous.call_id.clone(),
                through_journal: previous.through_journal,
            }),
        },
        input: AuxiliaryInputEvidence::Compaction {
            cut: checkpoint.read_cut.clone(),
            source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(&ranges),
            previous_summary: Some(previous.clone()),
            output_strategy: rustx_model::structured::StructuredOutputStrategy::Prompt,
        },
        semantic_input_fingerprint: auxiliary_fingerprint('a'),
        invocation_fingerprint: auxiliary_fingerprint('b'),
        selected_message_ids: vec![],
    };
    let mut foreign = start.clone();
    foreign.business_source = AuxiliaryBusinessSource::Compaction {
        operation_id: CompactionOperationId::new("other"),
        preceding_call: None,
    };
    assert!(
        source
            .commit_auxiliary_call_start_with_sources(
                &foreign,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err()
    );
    let mut unconfirmed = start.clone();
    if let AuxiliaryInputEvidence::Compaction {
        previous_summary: Some(reference),
        ..
    } = &mut unconfirmed.input
    {
        reference.through_journal = incomplete_through;
    }
    assert!(
        source
            .commit_auxiliary_call_start_with_sources(
                &unconfirmed,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err()
    );
    let mut future = start.clone();
    if let AuxiliaryInputEvidence::Compaction {
        previous_summary: Some(reference),
        ..
    } = &mut future.input
    {
        reference.through_journal = u64::MAX;
    }
    assert!(
        source
            .commit_auxiliary_call_start_with_sources(
                &future,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err()
    );
    let mut cross = start.clone();
    if let AuxiliaryInputEvidence::Compaction {
        previous_summary: Some(reference),
        ..
    } = &mut cross.input
    {
        reference.conversation_id = ConversationId::generate();
    }
    assert!(
        source
            .commit_auxiliary_call_start_with_sources(
                &cross,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err()
    );
    let mut self_ref = start.clone();
    if let AuxiliaryInputEvidence::Compaction {
        previous_summary: Some(reference),
        ..
    } = &mut self_ref.input
    {
        reference.call_id = next.clone();
    }
    assert!(
        source
            .commit_auxiliary_call_start_with_sources(
                &self_ref,
                ranges.clone().into(),
                chrono::Utc::now()
            )
            .is_err()
    );
    source
        .commit_auxiliary_call_start_with_sources(&start, ranges.clone().into(), chrono::Utc::now())
        .unwrap();
    let request_id =
        RequestId::generate_auxiliary(&crate::runtime::identity::SystemUuidV7Generator).unwrap();
    source
        .commit_auxiliary_request_start(
            &AuxiliaryRequestStart {
                invocation: rustx_model::auxiliary::fixture_invocation_identity(),
                call_id: next.clone(),
                ordinal: 0,
                request_id: request_id.clone(),
                model: "fixture/summary".into(),
            },
            chrono::Utc::now(),
        )
        .unwrap();
    settle_summary_call(&source, next.clone(), request_id);
    checkpoint.summary_generation = Some(summary_reference(
        &source,
        next,
        source.auxiliary_audit_cut().unwrap().journal,
    ));
    source
        .commit_projection(commit_input(
            &source,
            operation.as_str(),
            checkpoint,
            &CancellationSignal::new(),
        ))
        .unwrap();
    let lineage = source
        .read_lineage_cut(source.load_head().unwrap().revision)
        .unwrap();
    let destination_id = ConversationId::generate();
    let mut projections = lineage
        .projections
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for projection in &mut projections {
        projection.activation.destination_installation = Some(
            crate::runtime::identity::LineageInstallationId::new("copied"),
        );
        projection.candidate.read_cut.conversation_id = destination_id.clone();
        projection.candidate.read_cut.journal = JournalFrontier(0);
        projection.candidate.read_cut.transcript =
            rustx_transcript::durable::canonical::TranscriptCursor::new(0);
        projection.candidate.items.edit_fixture(|items| {
            for item in items {
                if let CheckpointMessage::Derived(body) = &mut item.message {
                    for reference in body.sources.fixture_mut() {
                        reference.conversation_id = destination_id.clone();
                    }
                }
            }
        });
        projection.fingerprint = projection.candidate.fingerprint();
    }
    let seed = rustx_session::LineageSeed::history(canonical)
        .with_projections(projections.try_into().unwrap())
        .unwrap();
    let destination = Session::open(destination_id, &root.path().join("fork.sqlite")).unwrap();
    destination.initialize_lineage(&seed).unwrap();
    drop(source);
    std::fs::remove_file(source_path).unwrap();
    let inherited = destination
        .read_lineage_cut(destination.load_head().unwrap().revision)
        .unwrap();
    assert_eq!(inherited.projections, *seed.projections());
}

#[test]
#[allow(clippy::too_many_lines)]
fn failed_native_summary_and_successful_prompt_summary_survive_fork() {
    use rustx_model::auxiliary::{AuxiliarySourceRange, AuxiliarySourceRole};
    use rustx_model::structured::StructuredOutputStrategy;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("native-fallback.sqlite");
    let source = Session::open(ConversationId::generate(), &path).unwrap();
    let canonical = vec![message(1)];
    source.initialize(&canonical).unwrap();
    let mut checkpoint = candidate(&source, "fallback", vec![summary("result")]);
    let operation = CompactionOperationId::new("native-fallback");
    begin_compaction(&source, &operation);
    let primary_occupancy = source
        .observation_occupancy(source.auxiliary_audit_cut().unwrap().journal)
        .unwrap();
    let ranges = vec![AuxiliarySourceRange {
        projection_index: 0,
        role: AuxiliarySourceRole::User,
        byte_start: 0,
        byte_end: 5,
    }];
    let no_request = crate::runtime::identity::AuxiliaryCallId::generate();
    source
        .commit_auxiliary_call_start_with_sources(
            &AuxiliaryCallStart {
                call_id: no_request.clone(),
                purpose: AuxiliaryAttribution::new("summary").unwrap(),
                trigger: AuxiliaryAttribution::new("automatic").unwrap(),
                business_source: AuxiliaryBusinessSource::Compaction {
                    operation_id: operation.clone(),
                    preceding_call: None,
                },
                input: AuxiliaryInputEvidence::Compaction {
                    cut: checkpoint.read_cut.clone(),
                    source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(&ranges),
                    previous_summary: None,
                    output_strategy: StructuredOutputStrategy::Native,
                },
                semantic_input_fingerprint: auxiliary_fingerprint('a'),
                invocation_fingerprint: auxiliary_fingerprint('b'),
                selected_message_ids: vec![],
            },
            ranges.clone().into(),
            chrono::Utc::now(),
        )
        .unwrap();
    let no_request_terminal = rustx_session::auxiliary::auxiliary_settlement_envelope(
        source.conversation_id().clone(),
        chrono::Utc::now(),
        RuntimeEvent::AuxiliaryCallSettled {
            call_id: no_request.clone(),
            outcome: AuxiliaryCallOutcome::Failed,
            request_evidence: None,
        },
    )
    .unwrap();
    source
        .commit_auxiliary_call_settlement(no_request_terminal)
        .unwrap();
    let no_request_ref = summary_reference(
        &source,
        no_request,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    let (failed, request) = start_fragment_call(
        &source,
        &operation,
        checkpoint.read_cut.clone(),
        Some(preceding(&no_request_ref)),
        None,
        ranges.clone(),
        StructuredOutputStrategy::Native,
    );
    settle_summary_call_with_outcome(
        &source,
        failed.clone(),
        request,
        AuxiliaryCallOutcome::Failed,
    );
    let failed_ref = summary_reference(
        &source,
        failed,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    let (final_call, request) = start_fragment_call(
        &source,
        &operation,
        checkpoint.read_cut.clone(),
        Some(preceding(&failed_ref)),
        None,
        ranges.clone(),
        StructuredOutputStrategy::PromptFallback {
            operation_id: operation.clone(),
        },
    );
    settle_summary_call(&source, final_call.clone(), request);
    let final_ref = summary_reference(
        &source,
        final_call,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    let event = |accepted_fragments, source_ranges: Vec<_>, generation| RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: source.conversation_id().clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
        event: RuntimeEvent::CompactionChunkAccepted {
            operation_id: operation.clone(),
            accepted_fragments,
            source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(&source_ranges)
                .unwrap(),
            generation,
        },
    };
    assert!(
        source
            .append_fixture_event(event(1, ranges.clone(), None))
            .is_err()
    );
    let mut wrong = ranges.clone();
    wrong[0].byte_end -= 1;
    assert!(
        source
            .append_fixture_event(event(1, wrong, Some(final_ref.clone())))
            .is_err()
    );
    assert!(
        source
            .append_fixture_event(event(1, ranges.clone(), Some(failed_ref.clone())))
            .is_err()
    );
    source
        .append_fixture_event(event(1, ranges.clone(), Some(final_ref.clone())))
        .unwrap();
    assert!(
        source
            .append_fixture_event(event(2, ranges.clone(), Some(final_ref.clone())))
            .is_err()
    );
    let (replayed, request) = start_fragment_call(
        &source,
        &operation,
        checkpoint.read_cut.clone(),
        Some(preceding(&final_ref)),
        Some(final_ref.clone()),
        ranges.clone(),
        StructuredOutputStrategy::Prompt,
    );
    settle_summary_call(&source, replayed.clone(), request);
    let replayed_ref = summary_reference(
        &source,
        replayed,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    assert!(
        source
            .append_fixture_event(event(2, ranges.clone(), Some(replayed_ref.clone())))
            .is_err()
    );
    let (reduction, request) = start_fragment_call(
        &source,
        &operation,
        checkpoint.read_cut.clone(),
        Some(preceding(&replayed_ref)),
        Some(final_ref.clone()),
        Vec::new(),
        StructuredOutputStrategy::Prompt,
    );
    settle_summary_call(&source, reduction.clone(), request);
    let reduction_ref = summary_reference(
        &source,
        reduction,
        source.auxiliary_audit_cut().unwrap().journal,
    );
    let mut next_range = ranges.clone();
    next_range[0].byte_start = 5;
    next_range[0].byte_end = 10;
    let (next, request) = start_fragment_call(
        &source,
        &operation,
        checkpoint.read_cut.clone(),
        Some(preceding(&reduction_ref)),
        Some(reduction_ref),
        next_range.clone(),
        StructuredOutputStrategy::Prompt,
    );
    settle_summary_call(&source, next.clone(), request);
    let next_ref = summary_reference(&source, next, source.auxiliary_audit_cut().unwrap().journal);
    source
        .append_fixture_event(event(2, next_range, Some(next_ref.clone())))
        .unwrap();
    assert_eq!(
        source
            .observation_occupancy(source.auxiliary_audit_cut().unwrap().journal)
            .unwrap(),
        primary_occupancy
    );
    checkpoint.summary_generation = Some(next_ref);
    source
        .commit_projection(commit_input(
            &source,
            operation.as_str(),
            checkpoint,
            &CancellationSignal::new(),
        ))
        .unwrap();
    let lineage = source
        .read_lineage_cut(source.load_head().unwrap().revision)
        .unwrap();
    let destination_id = ConversationId::generate();
    let mut projections = lineage
        .projections
        .iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for projection in &mut projections {
        projection.activation.destination_installation = Some(
            crate::runtime::identity::LineageInstallationId::new("fallback-copy"),
        );
        projection.candidate.read_cut.conversation_id = destination_id.clone();
        projection.candidate.read_cut.journal = JournalFrontier(0);
        projection.candidate.read_cut.transcript =
            rustx_transcript::durable::canonical::TranscriptCursor::new(0);
        projection.candidate.items.edit_fixture(|items| {
            for item in items {
                if let CheckpointMessage::Derived(body) = &mut item.message {
                    for reference in body.sources.fixture_mut() {
                        reference.conversation_id = destination_id.clone();
                    }
                }
            }
        });
        projection.fingerprint = projection.candidate.fingerprint();
    }
    let seed = rustx_session::LineageSeed::history(canonical)
        .with_projections(projections.try_into().unwrap())
        .unwrap();
    let destination =
        Session::open(destination_id, &root.path().join("fallback-fork.sqlite")).unwrap();
    destination.initialize_lineage(&seed).unwrap();
    drop(source);
    std::fs::remove_file(path).unwrap();
    let retained = destination
        .read_lineage_cut(destination.load_head().unwrap().revision)
        .unwrap();
    assert_eq!(retained.projections, *seed.projections());
}

#[test]
fn local_checkpoint_rejects_unconfirmed_or_unsuccessful_summary_without_partial_commit() {
    for status in [
        "open",
        "failed",
        "cancelled",
        "completed_after_cut",
        "physical_terminal_before_call_settlement",
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = Session::open(
            ConversationId::generate(),
            &root.path().join("summary-admission.sqlite"),
        )
        .unwrap();
        store.initialize(&[message(1)]).unwrap();
        store
            .commit_projection(commit_input(
                &store,
                "preceding-operation",
                candidate(&store, "preceding", vec![summary("retained head")]),
                &CancellationSignal::new(),
            ))
            .unwrap();
        let mut checkpoint = candidate(&store, "candidate", vec![summary("generated")]);
        let operation_id = CompactionOperationId::new("summary-operation");
        let (call_id, request_id) = start_summary_call(
            &store,
            AuxiliaryBusinessSource::Compaction {
                operation_id: operation_id.clone(),
                preceding_call: None,
            },
            true,
        );
        let started_cut = store.auxiliary_audit_cut().unwrap();
        let outcome = match status {
            "open" => None,
            "failed" => Some(AuxiliaryCallOutcome::Failed),
            "cancelled" => Some(AuxiliaryCallOutcome::Cancelled),
            _ => Some(AuxiliaryCallOutcome::Completed),
        };
        let settled = outcome.map(|outcome| {
            settle_summary_call_with_outcome(&store, call_id.clone(), request_id.unwrap(), outcome)
        });
        let current_cut = store.auxiliary_audit_cut().unwrap();
        let through = match status {
            "completed_after_cut" => started_cut.journal,
            "physical_terminal_before_call_settlement" => {
                settled
                    .as_ref()
                    .unwrap()
                    .request_terminal
                    .as_ref()
                    .unwrap()
                    .sequence
            }
            _ => current_cut.journal,
        };
        checkpoint.summary_generation = Some(summary_reference(&store, call_id.clone(), through));
        let before = (
            projection_authority_counts(&store),
            store.projection_head().unwrap(),
            store.compaction_resource_cut().unwrap(),
            store.load_auxiliary_call(&call_id, current_cut).unwrap(),
            store.load_canonical().unwrap(),
        );
        let error = store
            .commit_projection(commit_input(
                &store,
                operation_id.as_str(),
                checkpoint,
                &CancellationSignal::new(),
            ))
            .unwrap_err();
        assert!(
            error.to_string().contains("successfully completed Call"),
            "{status}: {error}"
        );
        assert_eq!(
            (
                projection_authority_counts(&store),
                store.projection_head().unwrap(),
                store.compaction_resource_cut().unwrap(),
                store.load_auxiliary_call(&call_id, current_cut).unwrap(),
                store.load_canonical().unwrap(),
            ),
            before,
            "{status}: rejected Summary dependency changed durable authority"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn summary_generation_dependency_rejects_missing_wrong_and_future_prerequisites() {
    let root = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &root.path().join("summary-invalid.sqlite"),
    )
    .unwrap();
    store.initialize(&[message(1)]).unwrap();

    let missing = candidate(&store, "summary-missing", vec![summary("missing")]);
    let operation = CompactionOperationId::new("operation:summary-missing");
    let (missing_call, _) = start_summary_call(
        &store,
        AuxiliaryBusinessSource::Compaction {
            operation_id: operation.clone(),
            preceding_call: None,
        },
        false,
    );
    let mut missing = missing;
    missing.summary_generation = Some(summary_reference(
        &store,
        missing_call,
        store.auxiliary_audit_cut().unwrap().journal,
    ));
    assert!(
        store
            .commit_projection(ProjectionCommitInput {
                direct: rustx_session::DirectDeclarations::default(),
                code_mode: None,
                prefix_proof: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(operation.clone())
                    .unwrap(),
                operation_id: operation,
                candidate: missing,
                owner: store.projection_owner(None).unwrap(),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap_err()
            .to_string()
            .contains("successfully completed")
    );

    let wrong_operation = CompactionOperationId::new("operation:summary-wrong-operation");
    let (call_id, request_id) = start_summary_call(
        &store,
        AuxiliaryBusinessSource::Compaction {
            operation_id: CompactionOperationId::new("operation:different"),
            preceding_call: None,
        },
        true,
    );
    settle_summary_call(&store, call_id.clone(), request_id.unwrap());
    let mut wrong = candidate(
        &store,
        "summary-wrong-operation",
        vec![summary("wrong operation")],
    );
    wrong.summary_generation = Some(summary_reference(
        &store,
        call_id.clone(),
        store.auxiliary_audit_cut().unwrap().journal,
    ));
    assert!(
        store
            .commit_projection(ProjectionCommitInput {
                direct: rustx_session::DirectDeclarations::default(),
                code_mode: None,
                prefix_proof: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(wrong_operation.clone())
                    .unwrap(),
                operation_id: wrong_operation,
                candidate: wrong,
                owner: store.projection_owner(None).unwrap(),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap_err()
            .to_string()
            .contains("business source")
    );

    let future_operation = CompactionOperationId::new("operation:summary-future");
    let mut future = candidate(&store, "summary-future", vec![summary("future")]);
    future.summary_generation = Some(summary_reference(
        &store,
        call_id,
        store.auxiliary_audit_cut().unwrap().journal + 1,
    ));
    assert!(
        store
            .commit_projection(ProjectionCommitInput {
                direct: rustx_session::DirectDeclarations::default(),
                code_mode: None,
                prefix_proof: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(future_operation.clone())
                    .unwrap(),
                operation_id: future_operation,
                candidate: future,
                owner: store.projection_owner(None).unwrap(),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap_err()
            .to_string()
            .contains("outside current native authority")
    );

    let wrong_purpose_operation = CompactionOperationId::new("operation:summary-wrong-purpose");
    let (wrong_purpose_call, wrong_purpose_request) = start_auxiliary_call(
        &store,
        AuxiliaryAttribution::new("btw").unwrap(),
        AuxiliaryBusinessSource::Compaction {
            operation_id: wrong_purpose_operation.clone(),
            preceding_call: None,
        },
        true,
    );
    settle_summary_call(
        &store,
        wrong_purpose_call.clone(),
        wrong_purpose_request.unwrap(),
    );
    let mut wrong_purpose = candidate(
        &store,
        "summary-wrong-purpose",
        vec![summary("wrong purpose")],
    );
    wrong_purpose.summary_generation = Some(summary_reference(
        &store,
        wrong_purpose_call,
        store.auxiliary_audit_cut().unwrap().journal,
    ));
    assert!(
        store
            .commit_projection(ProjectionCommitInput {
                direct: rustx_session::DirectDeclarations::default(),
                code_mode: None,
                prefix_proof: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(wrong_purpose_operation.clone())
                    .unwrap(),
                operation_id: wrong_purpose_operation,
                candidate: wrong_purpose,
                owner: store.projection_owner(None).unwrap(),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap_err()
            .to_string()
            .contains("must name a Summary Call")
    );
}

mod checkpoint_pages;
pub(crate) mod fragment_progress;
mod trace_preview_tests;

#[test]
fn append_does_not_reread_prior_checkpoint_dependencies_but_the_selected_head_checks_them() {
    let store = store();
    let messages: Vec<_> = (1..=3).map(message).collect();
    store.initialize(&messages).unwrap();
    let original = CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(
            store.conversation_id(),
            &messages[0],
        )),
        call_sources: Vec::new(),
        result_call: None,
    };
    store
        .commit_projection(commit_input(
            &store,
            "append-check",
            candidate(&store, "append-head", vec![original]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    store.append_canonical(&message(4)).unwrap();
    let full = store.load_head().unwrap();
    assert_eq!(
        full.active_message_ids,
        vec![MessageId::new("M1"), MessageId::new("M4")]
    );
    assert_eq!(store.validate_head().unwrap(), full.revision);
    assert_eq!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .activation
            .activation
            .0,
        full.compaction_generation
    );
    store.lock().unwrap().execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM entries WHERE message_id='M1'; PRAGMA foreign_keys=ON").unwrap();
    assert!(
        matches!(store.validate_head(), Err(StoreError::InvalidReference(detail)) if detail.contains("Original dependency"))
    );
    store.append_canonical(&message(5)).unwrap();
    assert!(
        matches!(store.validate_head(), Err(StoreError::InvalidReference(detail)) if detail.contains("Original dependency"))
    );
    assert!(
        rustx_session::sqlite::canonical::ledger::ledger_message_exists(
            &store.lock().unwrap(),
            &MessageId::new("M5")
        )
        .unwrap()
    );
}

#[test]
fn auxiliary_history_excludes_the_incomplete_tool_batch_at_the_exact_cached_or_cold_cut() {
    use rustx_identity::{ToolCallId, ToolId};
    use rustx_transcript::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ToolCallOccurrenceRef,
        ToolMessageBlock,
    };
    for (warm, compacted) in [(false, false), (true, false), (false, true), (true, true)] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        if compacted {
            store
                .commit_projection(commit_input(
                    &store,
                    "eligible-prefix",
                    candidate(&store, "eligible-head", vec![summary("Compacted history")]),
                    &CancellationSignal::new(),
                ))
                .unwrap();
        }
        if warm {
            store.projected_history().unwrap();
        }
        let call = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("pending-assistant"),
            content: ["completed-call", "pending-call"]
                .into_iter()
                .map(|id| {
                    AssistantContentBlock::ToolCall(rustx_transcript::tools::types::ToolCall {
                        id: ToolCallId::new(id),
                        tool_id: ToolId::new("tool"),
                        name: "tool".into(),
                        arguments: serde_json::json!({}),
                        arguments_error: None,
                    })
                })
                .collect(),
        });
        store.append_canonical(&call).unwrap();
        store
            .append_canonical(&MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new("first-result"),
                tool_call_id: ToolCallId::new("completed-call"),
                tool_id: ToolId::new("tool"),
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("pending-assistant"),
                    ContentBlockIndex::new(0),
                ),
                result: rustx_session::sqlite::test_support::success_result("First complete")
                    .into(),
            }))
            .unwrap();
        store.append_canonical(&message(3)).unwrap();
        let full = store.compaction_resource_cut().unwrap();
        let (history, cut) = store.auxiliary_history().unwrap();
        assert_eq!(history.cut.ledger, LedgerFrontier(1));
        assert_eq!(cut.ledger, history.cut.ledger);
        assert_eq!(cut.journal, full.journal);
        assert_eq!(history.messages.len(), 1);
        assert_eq!(
            history.cut.base_frontier,
            LedgerFrontier(u64::from(compacted))
        );
        assert_eq!(history.cut.activation.0 > 0, compacted);
        if compacted {
            assert!(history.messages[0].canonical_id().is_none());
        } else {
            assert_eq!(
                history.messages[0].canonical_id(),
                Some(&MessageId::new("M1"))
            );
        }
        assert!(
            store.projected_history().is_err(),
            "primary selection remains strict"
        );
        assert_eq!(store.compaction_resource_cut().unwrap(), full);
        store
            .append_canonical(&MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new("tool-result"),
                tool_call_id: ToolCallId::new("pending-call"),
                tool_id: ToolId::new("tool"),
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("pending-assistant"),
                    ContentBlockIndex::new(1),
                ),
                result: rustx_session::sqlite::test_support::success_result("Tool complete").into(),
            }))
            .unwrap();
        let (after, cut) = store.auxiliary_history().unwrap();
        assert_eq!(cut.ledger, LedgerFrontier(5));
        assert_eq!(after.messages.len(), 5);
        assert_eq!(after.tool_associations.len(), 2);
        assert_eq!(store.projected_history().unwrap(), after);
    }
}

#[test]
fn native_history_actual_leases_canonical_ledger_allocations_before_and_after_resume() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut state = rustx_session::working_set::WorkingSet::new();
    state.bind_bodies(store.canonical_bodies());
    let mut old_cut = None;
    for h in 1..=512 {
        let value = message(h);
        store.append_canonical(&value).unwrap();
        state.commit(value).unwrap();
        let history = store.projected_history().unwrap();
        let actual = history
            .messages
            .get(usize::try_from(h).unwrap() - 1)
            .unwrap()
            .as_canonical()
            .unwrap();
        assert!(std::ptr::eq(actual, state.get(actual.id()).unwrap()));
        if h == 8 {
            old_cut = Some(history);
        }
    }
    let history = store.projected_history().unwrap();
    let restored = rustx_session::working_set::WorkingSet::from_shared_durable_head(
        (0..history.messages.len()).map(|i| history.messages.shared(i)),
        history
            .messages
            .iter()
            .map(|m| m.canonical_id().unwrap().clone())
            .collect(),
        rustx_session::working_set::SurfaceRevision::new(history.cut.ledger.0),
        history.cut.activation.0,
    )
    .unwrap();
    for actual in &history.messages {
        let actual = actual.as_canonical().unwrap();
        assert!(std::ptr::eq(actual, restored.get(actual.id()).unwrap()));
    }
    assert_eq!(
        old_cut.unwrap().messages.to_vec(),
        (1..=8).map(|i| message(i).into()).collect::<Vec<_>>()
    );
}

#[test]
fn selected_history_crosses_8192_on_warm_and_cold_reads() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let messages: Vec<_> = (1..=8192).map(message).collect();
    store.append_canonical_batch(&messages).unwrap();
    assert_eq!(store.projected_history().unwrap().messages.len(), 8192);
    store.append_canonical(&message(8193)).unwrap();
    let warm = store.projected_history().unwrap();
    assert_eq!(warm.messages.len(), 8193);
    drop(store);
    let store = Session::open_existing(id, &path).unwrap();
    assert_eq!(
        store.projected_history().unwrap().messages.to_vec(),
        warm.messages.to_vec()
    );
}

fn half_mib_message(n: u64) -> MessageBlock {
    let mut value = message(n);
    let MessageBlock::User(user) = &mut value else {
        unreachable!()
    };
    user.content = vec![UserContentBlock::Text(TextBlock {
        text: format!("{n}-{}", "x".repeat(512 * 1024)),
    })];
    value
}

fn assert_spilled_history(history: &rustx_session::projection::HistoricalModelInput, count: usize) {
    let limit = ResourceLimits::default().total_bytes;
    assert_eq!(history.messages.len(), count);
    assert_eq!(history.input_manifest.len(), count);
    assert!(history.input_manifest.resident_history_bytes() <= limit);
    assert!(history.messages.visible_bytes(0..count).unwrap() > u64::try_from(limit).unwrap());
    let mut bodies = history.messages.try_shared_iter();
    for n in 1..=count {
        let lease = bodies.next().unwrap().unwrap();
        assert_eq!(
            lease.as_canonical(),
            Some(&half_mib_message(u64::try_from(n).unwrap()))
        );
        if n == count {
            let weak = std::sync::Arc::downgrade(&lease);
            drop(lease);
            assert!(
                weak.upgrade().is_none(),
                "streamed spill body remained pinned"
            );
        }
    }
    assert!(bodies.next().is_none());
    assert_eq!(
        history.messages.semantic_fingerprint(),
        history.input_manifest.semantic_digest().unwrap()
    );
}

#[test]
fn selected_history_spills_complete_warm_cold_and_checkpoint_bodies() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("large-history.sqlite");
    let scope = ConversationId::generate();
    let store = Session::open(scope.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    for n in 1..=31 {
        store.append_canonical(&half_mib_message(n)).unwrap();
    }
    let prefix = store.projected_history().unwrap();
    for n in 32..=33 {
        store.append_canonical(&half_mib_message(n)).unwrap();
    }
    let warm = store.projected_history().unwrap();
    assert_spilled_history(&warm, 33);
    assert!(
        warm.messages
            .shares_prefix(prefix.input_manifest.root.as_ref())
    );
    assert_eq!(prefix.messages.len(), 31);
    assert_eq!(prefix.cut.ledger, LedgerFrontier(31));
    store.append_canonical(&half_mib_message(34)).unwrap();
    let extended = store.projected_history().unwrap();
    assert!(
        extended
            .messages
            .shares_prefix(warm.input_manifest.root.as_ref())
    );
    assert_eq!(
        warm.messages.try_shared(32).unwrap().as_canonical(),
        Some(&half_mib_message(33))
    );
    assert!(warm.messages.try_shared(33).is_err());
    drop(store);
    let store = Session::open(scope.clone(), &path).unwrap();
    let cold = store.projected_history().unwrap();
    assert_spilled_history(&cold, 34);
    assert_eq!(cold.input_manifest, extended.input_manifest);
    assert_eq!(
        cold.messages.semantic_fingerprint(),
        extended.messages.semantic_fingerprint()
    );
    let restored = rustx_session::working_set::WorkingSet::from_projected_head(
        cold.messages.clone(),
        rustx_session::working_set::SurfaceRevision::new(34),
        0,
    )
    .unwrap();
    assert_eq!(restored.active_ids().len(), 34);
    assert_eq!(
        restored.get(&MessageId::new("M34")),
        Some(&half_mib_message(34))
    );
    let items = cold.checkpoint_items(None).unwrap();
    store
        .commit_projection(commit_input(
            &store,
            "large-checkpoint",
            candidate(&store, "retained", items),
            &CancellationSignal::new(),
        ))
        .unwrap();
    drop(store);
    let store = Session::open(scope, &path).unwrap();
    let retained = store.projected_history().unwrap();
    assert_spilled_history(&retained, 34);
    assert_eq!(retained.input_manifest, cold.input_manifest);
    assert_eq!(retained.cut.base_frontier, LedgerFrontier(34));
    store.append_canonical(&half_mib_message(35)).unwrap();
    let tail = store.projected_history().unwrap();
    assert_eq!(tail.messages.len(), 35);
    assert_eq!(
        tail.messages.try_shared(34).unwrap().as_canonical(),
        Some(&half_mib_message(35))
    );
    assert_eq!(
        tail.input_manifest.resident_history_bytes(),
        retained.input_manifest.resident_history_bytes()
    );
}

#[test]
fn compaction_items_are_materialized_from_the_exact_checkpoint_and_tail() {
    let store = store();
    let initial: Vec<_> = (1..=8).map(message).collect();
    store.initialize(&initial).unwrap();
    let original = CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(
            store.conversation_id(),
            &initial[4],
        )),
        call_sources: Vec::new(),
        result_call: None,
    };
    let signal = CancellationSignal::new();
    let candidate = candidate(
        &store,
        "cold-items",
        vec![summary("exact Derived"), original],
    );
    let input = commit_input(&store, "cold-items-operation", candidate, &signal);
    store.commit_projection(input).unwrap();
    let checkpoint = store.projection_head().unwrap().unwrap();
    store.append_canonical(&message(9)).unwrap();
    let history = store.projected_history().unwrap();
    let mut expected = checkpoint.candidate.items.fixture_items();
    expected.push(CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(
            store.conversation_id(),
            &message(9),
        )),
        call_sources: Vec::new(),
        result_call: None,
    });
    assert_eq!(
        history.checkpoint_items(Some(&checkpoint)).unwrap(),
        expected
    );
    assert!(history.checkpoint_items(None).is_err());
    let mut changed = checkpoint.clone();
    changed
        .candidate
        .items
        .edit_fixture(|items| items.swap(0, 1));
    assert!(
        history.checkpoint_items(Some(&changed)).is_err(),
        "matching cut coordinates cannot authenticate changed checkpoint content"
    );
    store.append_canonical(&message(10)).unwrap();
    assert_eq!(
        history.checkpoint_items(Some(&checkpoint)).unwrap(),
        expected,
        "an old cut never takes the latest Tail"
    );
}

#[test]
fn ordinary_recovery_reads_no_completed_canonical_bodies_at_8_64_512_4096() {
    for h in [8, 64, 512, 4096] {
        let store = store();
        let messages: Vec<_> = (1..=h).map(message).collect();
        store.initialize(&messages).unwrap();
        rustx_session::sqlite::canonical::ledger::take_body_loads();
        rustx_session::sqlite::canonical::ledger::take_head_materializations();
        rustx_session::sqlite::compaction_resources::take_body_decodes();
        assert_eq!(
            rustx_session::recovery::inspection::inspect(
                &store,
                &rustx_transcript::runtime::types::SystemClock,
                true
            )
            .unwrap()
            .committed
            .repaired_tool_results
            .len(),
            0
        );
        assert_eq!(
            rustx_session::sqlite::canonical::ledger::take_head_materializations(),
            0,
            "{h}"
        );
        assert_eq!(
            rustx_session::sqlite::canonical::ledger::take_body_loads(),
            0,
            "{h}"
        );
        assert_eq!(
            rustx_session::sqlite::compaction_resources::take_body_decodes(),
            0,
            "{h}"
        );
    }
}

#[test]
fn idle_recovery_does_not_read_corrupt_message_ids_but_loading_the_head_rejects_them() {
    for expression in [
        "replace(hex(zeroblob(4097)),'00','x')",
        "NULL",
        "CAST(x'ff' AS TEXT)",
    ] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        store.lock().unwrap().execute_batch(&format!(
            "PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.id',{expression}); PRAGMA foreign_keys=ON"
        )).unwrap();
        assert!(store.load_head().is_err(), "{expression}");
        assert!(
            rustx_session::recovery::inspection::inspect(
                &store,
                &rustx_transcript::runtime::types::SystemClock,
                true
            )
            .unwrap()
            .committed
            .repaired_tool_results
            .as_slice()
            .is_empty(),
            "{expression}"
        );
    }
}

#[test]
fn idle_recovery_does_not_load_an_unselected_inconsistent_canonical_head() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',0) WHERE rowid=1",
            [],
        )
        .unwrap();
    assert!(store.load_head().is_err());
    assert_eq!(
        rustx_session::recovery::inspection::inspect(
            &store,
            &rustx_transcript::runtime::types::SystemClock,
            true
        )
        .unwrap()
        .committed
        .repaired_tool_results
        .as_slice(),
        []
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn recovery_result_ownership_uses_exact_primary_evidence_at_the_fact_cut() {
    use rustx_identity::{AttemptId, ToolCallId, ToolId};
    use rustx_transcript::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ToolMessageBlock,
    };
    let seeded = store();
    let call = rustx_transcript::tools::types::ToolCall {
        id: ToolCallId::new("owner-wire"),
        tool_id: ToolId::new("owner-tool"),
        name: "owner-tool".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("owner-assistant"),
        content: vec![AssistantContentBlock::ToolCall(call.clone())],
    });
    let result = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new("owner-assistant-recovered-tool-owner-wire"),
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            assistant.id().clone(),
            ContentBlockIndex::new(0),
        ),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id,
        result: rustx_session::sqlite::test_support::success_result("known result").into(),
    });
    seeded
        .initialize(&[assistant.clone(), result.clone()])
        .unwrap();
    assert!(
        seeded
            .recovery_tool_result_owner(result.id(), &call.id, 0)
            .unwrap()
            .is_none()
    );
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("owner-attempt".repeat(512));
    let envelope = |event| RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: Some(attempt.clone()),
        turn_id: None,
        timestamp: chrono::Utc::now(),
        event,
    };
    store
        .append_fixture_event(envelope(RuntimeEvent::AttemptStarted {
            attempt_id: attempt.clone(),
        }))
        .unwrap();
    let commit = store
        .append_canonical_with_event(
            &assistant,
            envelope(RuntimeEvent::AssistantMessageCommitted {
                aborted: false,
                message_id: assistant.id().clone(),
            }),
        )
        .unwrap();
    let commit = commit.0;
    let mut repaired = envelope(RuntimeEvent::ToolMessageCommitted {
        message_id: result.id().clone(),
        tool_call_id: call.id.clone(),
    });
    repaired.attempt_id = None;
    let repaired = store
        .append_canonical_with_event(&result, repaired)
        .unwrap()
        .0;
    let owner = store
        .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(owner.assistant_message_id, *assistant.id());
    assert_eq!(owner.attempt_id, attempt);
    assert!(
        store
            .recovery_tool_result_owner(result.id(), &call.id, commit.sequence - 1)
            .is_err()
    );
    assert!(
        store
            .recovery_tool_result_owner(
                result.id(),
                &ToolCallId::new("different-wire"),
                repaired.sequence
            )
            .is_err()
    );
    let original_commit: String = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT event_json FROM entries WHERE wire_sequence=?1",
            [commit.sequence],
            |row| row.get(0),
        )
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=?1",
            [commit.sequence],
        )
        .unwrap();
    assert!(
        store
            .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
            .is_err()
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=?1 WHERE wire_sequence=?2",
            rusqlite::params![original_commit, commit.sequence],
        )
        .unwrap();
    assert_eq!(
        store
            .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
            .unwrap()
            .unwrap(),
        owner
    );
    rustx_session::sqlite::canonical::ledger::take_body_loads();
    rustx_session::sqlite::compaction_resources::take_body_decodes();
    assert_eq!(
        rustx_session::recovery::inspection::inspect(
            &store,
            &rustx_transcript::runtime::types::SystemClock,
            true
        )
        .unwrap()
        .committed
        .repaired_tool_results
        .len(),
        0
    );
    assert_eq!(
        rustx_session::sqlite::canonical::ledger::take_body_loads(),
        0,
        "a settled result and its proposal are not recovery inputs"
    );
    assert_eq!(
        rustx_session::sqlite::compaction_resources::take_body_decodes(),
        0
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.message',json(json_set(message_json,'$.occurrence.block_index',1))) WHERE message_id=?1",
            [result.id().as_str()],
        )
        .unwrap();
    assert!(
        store
            .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
            .is_err(),
        "a valid Assistant commit cannot authenticate a forged physical occurrence"
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.message',json(json_set(message_json,'$.occurrence.block_index',0))) WHERE message_id=?1",
            [result.id().as_str()],
        )
        .unwrap();
    let original: String = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT message_json FROM entries WHERE message_id=?1",
            [result.id().as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let duplicate = format!(
        "{{\"id\":{},{}",
        serde_json::to_string(result.id()).unwrap(),
        original.strip_prefix('{').unwrap()
    );
    let mut unknown: serde_json::Value = serde_json::from_str(&original).unwrap();
    unknown["occurrence"]["unknown"] = serde_json::json!(true);
    for (damaged, reason, structured) in [
        (duplicate, "duplicate field", true),
        (
            serde_json::to_string(&unknown).unwrap(),
            "unknown field",
            true,
        ),
        (
            original.replacen("\"block_index\":0", "\"block_index\":-0", 1),
            "floating point",
            true,
        ),
        (
            original.replacen("\"role\":", "role:", 1),
            "key must be a string",
            false,
        ),
    ] {
        store
            .lock()
            .unwrap()
            .execute(
                if structured {
                    "UPDATE entries SET record=json_set(record,'$.message',json(?1)) WHERE message_id=?2"
                } else {
                    "UPDATE entries SET record=json_set(record,'$.message',?1) WHERE message_id=?2"
                },
                params![damaged, result.id().as_str()],
            )
            .unwrap();
        let error = store
            .load_messages(std::slice::from_ref(result.id()))
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert!(
            store
                .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
                .is_err(),
            "JSON scalar extraction cannot authenticate ambiguous primary ownership"
        );
    }
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET record=json_set(record,'$.message',json(?1)) WHERE message_id=?2",
            params![original, result.id().as_str()],
        )
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET attempt_id='changed-owner' WHERE wire_sequence=?1",
            [commit.sequence],
        )
        .unwrap();
    assert!(
        store
            .recovery_tool_result_owner(result.id(), &call.id, repaired.sequence)
            .is_err(),
        "Trace evidence never substitutes a missing primary ownership proof"
    );
}

#[test]
fn recovery_preserves_an_oversized_unsettled_assistant_without_compaction_policy() {
    use rustx_identity::{ToolCallId, ToolId};
    use rustx_transcript::message::types::{AssistantContentBlock, AssistantMessageBlock};
    let store = store();
    let assistant = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("oversized-unsettled"),
        content: vec![
            AssistantContentBlock::Text(rustx_transcript::message::content::TextBlock {
                text: "x".repeat(2 * 1024 * 1024),
            }),
            AssistantContentBlock::ToolCall(rustx_transcript::tools::types::ToolCall {
                id: ToolCallId::new("oversized-wire"),
                tool_id: ToolId::new("oversized-tool"),
                name: "oversized-tool".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            }),
        ],
    });
    store.initialize(std::slice::from_ref(&assistant)).unwrap();
    let evidence = rustx_session::recovery::inspection::inspect(
        &store,
        &rustx_transcript::runtime::types::SystemClock,
        true,
    )
    .unwrap();
    assert_eq!(
        evidence.committed.repaired_tool_results,
        [ToolCallId::new("oversized-wire")]
    );
    let canonical = store.load_canonical().unwrap();
    assert_eq!(canonical[0], assistant);
    let MessageBlock::Tool(result) = &canonical[1] else {
        panic!("missing closed tool")
    };
    assert_eq!(result.tool_call_id, ToolCallId::new("oversized-wire"));
    assert_eq!(result.occurrence.assistant_message_id, *assistant.id());
    assert_eq!(result.occurrence.block_index.get(), 1);
}

pub use rustx_session::sqlite::projection::*;
