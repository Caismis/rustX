//! Real durable fixtures; gates are completion/queue boundaries, never sleeps.
use super::*;
use crate::durable::{AuxiliarySettlementCommit, ConversationStore};
use crate::durable::{
    CanonicalStore, JournalStore, ObservationStore, ProjectionStore, RequestStore,
};
use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use crate::model::auxiliary::{
    AuxiliaryAttribution, AuxiliaryCallStart, AuxiliaryFingerprint, AuxiliaryRequestStart,
};
use crate::model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use crate::model::generation_evidence::GenerationEvidence;
use crate::model::{ModelFinishReason, ModelRequestOwner, ModelUsage};
use crate::runtime::identity::{AuxiliaryCallId, RequestId};
use crate::session_archive::{SessionArchiveCut, SessionArchiveProducer};
use crate::tools::artifacts::ArtifactStore;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use tokio_util::sync::CancellationToken;

mod integrity_tests;

async fn decode(cut: SessionArchiveCut) -> BTreeMap<String, Vec<u8>> {
    let mut stream = cut.stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.recv().await {
        bytes.extend(chunk.unwrap());
    }
    decode_bytes(bytes)
}
fn decode_bytes(bytes: Vec<u8>) -> BTreeMap<String, Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut files = BTreeMap::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        assert!(files.insert(entry.name().to_owned(), bytes).is_none());
    }
    files
}
fn records(
    files: &BTreeMap<String, Vec<u8>>,
    conversation: &ConversationId,
    name: &str,
) -> Vec<serde_json::Value> {
    std::str::from_utf8(&files[&format!("sessions/{conversation}/{name}.jsonl")])
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn auxiliary_fingerprint(byte: char) -> AuxiliaryFingerprint {
    AuxiliaryFingerprint::new(byte.to_string().repeat(64)).unwrap()
}

fn auxiliary_event(store: &SqliteConversationStore, event: RuntimeEvent) -> RuntimeEventEnvelope {
    crate::durable::auxiliary::auxiliary_settlement_envelope(
        store.conversation_id().clone(),
        Utc::now(),
        event,
    )
    .unwrap()
}

pub(super) fn start_auxiliary(
    store: &SqliteConversationStore,
    purpose: AuxiliaryAttribution,
    trigger: AuxiliaryAttribution,
) -> (AuxiliaryCallId, RequestId) {
    let call_id = AuxiliaryCallId::generate();
    let request_id =
        RequestId::generate_auxiliary(&crate::runtime::identity::SystemUuidV7Generator).unwrap();
    store
        .commit_auxiliary_call_start(
            &AuxiliaryCallStart {
                call_id: call_id.clone(),
                purpose,
                trigger,
                business_source: crate::model::auxiliary::AuxiliaryBusinessSource::Independent,
                input: crate::model::auxiliary::AuxiliaryInputEvidence::Historical {
                    cut: store.compaction_resource_cut().unwrap(),
                },
                selected_message_ids: store
                    .load_canonical()
                    .unwrap()
                    .iter()
                    .take(32)
                    .map(|message| message.id().clone())
                    .collect(),
                semantic_input_fingerprint: auxiliary_fingerprint('a'),
                invocation_fingerprint: auxiliary_fingerprint('b'),
            },
            Utc::now(),
        )
        .unwrap();
    store
        .commit_auxiliary_request_start(
            &AuxiliaryRequestStart {
                invocation: crate::model::auxiliary::fixture_invocation_identity(),
                call_id: call_id.clone(),
                ordinal: 0,
                request_id: request_id.clone(),
                model: "fixture/auxiliary-model".into(),
            },
            Utc::now(),
        )
        .unwrap();
    (call_id, request_id)
}

pub(super) fn settle_auxiliary(
    store: &SqliteConversationStore,
    call_id: AuxiliaryCallId,
    request_id: RequestId,
    completed: bool,
) -> AuxiliarySettlementCommit {
    let owner = ModelRequestOwner::Auxiliary {
        call_id: call_id.clone(),
        ordinal: 0,
    };
    let usage = ModelUsage {
        input_tokens: Some(41),
        output_tokens: Some(7),
        total_tokens: Some(48),
        details: None,
    };
    let generation = GenerationEvidence {
        dispatch_after_start_ms: Some(3),
        first_output_ms: Some(8),
        last_output_ms: Some(21),
        terminal_ms: 25,
    };
    let terminal = auxiliary_event(
        store,
        if completed {
            RuntimeEvent::ModelRequestCompleted {
                owner,
                request_id,
                finish_reason: ModelFinishReason::Stop,
                usage: Some(usage),
                generation: Some(generation),
            }
        } else {
            RuntimeEvent::ModelRequestFailed {
                owner,
                request_id,
                error: ModelError {
                    kind: ModelErrorKind::Authentication,
                    message: "AUX_PROVIDER_DIAGNOSTIC_SECRET".into(),
                    provider_code: Some("AUX_PROVIDER_CODE_SECRET".into()),
                    retry_disposition: ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
                usage: Some(usage),
                generation: Some(generation),
            }
        },
    );
    let (evidence_request, evidence_usage, observed) = match &terminal.event {
        RuntimeEvent::ModelRequestCompleted {
            request_id,
            usage,
            finish_reason,
            ..
        } => (
            request_id.clone(),
            usage.clone(),
            crate::model::auxiliary::AuxiliaryObservedProviderTerminal::Completed {
                finish_reason: finish_reason.into(),
            },
        ),
        RuntimeEvent::ModelRequestFailed {
            request_id,
            usage,
            error,
            ..
        } => (
            request_id.clone(),
            usage.clone(),
            crate::model::auxiliary::AuxiliaryObservedProviderTerminal::Failed {
                kind: error.kind.clone(),
            },
        ),
        _ => unreachable!(),
    };
    let request_evidence = crate::model::auxiliary::AuxiliaryRequestEvidence {
        request_id: evidence_request,
        observed_provider_terminal: Some(observed),
        usage: evidence_usage,
        usage_completeness: crate::model::auxiliary::AuxiliaryUsageCompleteness::Complete,
        remote_execution_uncertainty: false,
    };
    let settled = auxiliary_event(
        store,
        RuntimeEvent::AuxiliaryCallSettled {
            call_id,
            request_evidence: Some(request_evidence),
            outcome: if completed {
                crate::model::auxiliary::AuxiliaryCallOutcome::Completed
            } else {
                crate::model::auxiliary::AuxiliaryCallOutcome::Failed
            },
        },
    );
    store
        .commit_auxiliary_request_settlement(terminal, settled)
        .unwrap()
}

#[tokio::test]
async fn archive_v6_contract_preserves_accepted_contributions_and_journal_vocabulary() {
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let status_id = MessageId::new("archive-v3-status");
    let mut snapshot = todo_status_start_snapshot(
        store.load_head().unwrap().revision.next(),
        status_id.clone(),
        ContributionEmission {
            key: "active_actionable".into(),
            fingerprint: "archive-v3-fingerprint".into(),
        },
    );
    freeze_session_test_input(&store, &mut snapshot, &[todo_status(status_id.as_str())]);
    store
        .commit_model_turn_start(&[todo_status(status_id.as_str())], &snapshot, Utc::now())
        .unwrap();
    let cut =
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap();
    let files = decode(cut).await;
    let manifest: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "rustx-session-archive/v11");
    assert_eq!(
        manifest["schemas"],
        serde_json::json!({
            "messages": 1, "surface": 1, "requests": 5, "projections":2,
        })
    );
    let requests = records(&files, &conversation, "requests");
    assert_eq!(requests.len(), 1);
    assert_ne!(
        snapshot.contributions,
        [] as [crate::context::contribution::ContributionStart; 0]
    );
    assert_eq!(
        requests[0]["contributions"],
        serde_json::json!(snapshot.contributions)
    );
    assert!(requests[0].get("agent_status").is_none());
    assert_eq!(
        requests[0]["identity"],
        serde_json::json!(snapshot.identity)
    );
    assert!(!files.contains_key(&format!("sessions/{conversation}/journal.jsonl")));
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One gated cross-authority history cut.
async fn archive_cut_excludes_live_writes_and_later_descendants() {
    let (directory, catalog, _) = open_catalog();
    let secret_text = "literal user text: Authorization: Bearer sk-authored-123";
    let (conversation, session, _) = append_history(&catalog, &[user("before", secret_text)]);
    let store = store_for(&catalog, &session, &conversation);
    let child = super::deletion_tests::child(directory.path(), &store, 1, false);
    let status_id = MessageId::new("archive-status");
    let mut snapshot = todo_status_start_snapshot(
        store.load_head().unwrap().revision.next(),
        status_id.clone(),
        ContributionEmission {
            key: "active_actionable".into(),
            fingerprint: "archive-fingerprint".into(),
        },
    );
    freeze_session_test_input(&store, &mut snapshot, &[todo_status(status_id.as_str())]);
    let receipt = store
        .commit_model_turn_start(&[todo_status(status_id.as_str())], &snapshot, Utc::now())
        .unwrap();
    let mut terminal = receipt.started;
    terminal.event_id = crate::runtime::identity::EventId::new("archive-terminal");
    terminal.sequence = 0;
    terminal.event = crate::events::types::RuntimeEvent::ModelRequestCompleted {
        owner: crate::model::ModelRequestOwner::Agent {
            identity: snapshot.identity.clone(),
        },
        request_id: snapshot.request_id.clone(),
        finish_reason: crate::model::ModelFinishReason::Stop,
        usage: None,
        generation: Some(crate::model::generation_evidence::GenerationEvidence {
            dispatch_after_start_ms: Some(2),
            first_output_ms: Some(3),
            last_output_ms: Some(4),
            terminal_ms: 5,
        }),
    };
    store.append_event(terminal).unwrap();
    fs::write(
        directory.path().join("credentials"),
        "INFRASTRUCTURE_SECRET",
    )
    .unwrap();
    let cut =
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap();
    let (reached, wait_reached) = tokio::sync::oneshot::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    let producing = tokio::task::spawn_blocking(move || {
        let mut writer = GatedWriter {
            reached: Some(reached),
            proceed,
            bytes: Vec::new(),
        };
        cut.write_test(&mut writer).unwrap();
        writer.bytes
    });
    wait_reached.await.unwrap();
    // ZIP writing is parked at its first write. Writers must progress, and a
    // TRUNCATE checkpoint below proves no capture read snapshot survives either.
    store
        .append_canonical(&user("after", "EXCLUDED_AFTER_CUT"))
        .unwrap();
    let later = super::deletion_tests::child(directory.path(), &store, 2, false);
    let child_path = crate::runtime::subagent::session_store_path(directory.path(), &session);
    let child_store = SqliteConversationStore::open(child.clone(), &child_path).unwrap();
    child_store
        .append_canonical(&user("child-later", "CHILD_AFTER_CUT"))
        .unwrap();
    let mut later_request = snapshot.clone();
    later_request.identity.retry_number = 1;
    later_request.request_id = later_request.identity.request_id();
    later_request.provisional_message_id = later_request.identity.provisional_message_id();
    later_request.canonical_frontier =
        crate::context::resources::LedgerFrontier(store.load_head().unwrap().revision.get());
    later_request.request_context_ids.clear();
    later_request.contributions.clear();
    freeze_session_test_input(&store, &mut later_request, &[]);
    let later_receipt = store
        .commit_model_turn_start(&[], &later_request, Utc::now())
        .unwrap();
    let mut later_terminal = later_receipt.started;
    later_terminal.sequence = 0;
    later_terminal.event_id = crate::runtime::identity::EventId::new("later-terminal");
    later_terminal.event = crate::events::types::RuntimeEvent::ModelRequestCompleted {
        owner: crate::model::ModelRequestOwner::Agent {
            identity: later_request.identity.clone(),
        },
        request_id: later_request.request_id,
        finish_reason: crate::model::ModelFinishReason::Stop,
        usage: None,
        generation: Some(crate::model::generation_evidence::GenerationEvidence {
            dispatch_after_start_ms: None,
            first_output_ms: None,
            last_output_ms: None,
            terminal_ms: 99,
        }),
    };
    store.append_event(later_terminal).unwrap();
    for database in [catalog.database_path(&session), child_path] {
        let checkpoint = rusqlite::Connection::open(database).unwrap();
        checkpoint.busy_timeout(std::time::Duration::ZERO).unwrap();
        let result: (i64, i64, i64) = checkpoint
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(result, (0, 0, 0), "slow ZIP must not pin a WAL snapshot");
    }
    release.send(()).unwrap();
    let files = decode_bytes(producing.await.unwrap());
    let manifest: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["format"], "rustx-session-archive/v11");
    assert_eq!(manifest["conversations"].as_array().unwrap().len(), 2);
    assert!(files.contains_key(&format!("sessions/{child}/messages.jsonl")));
    assert!(!files.contains_key(&format!("sessions/{later}/messages.jsonl")));
    assert_eq!(records(&files, &conversation, "messages").len(), 2);
    assert_eq!(records(&files, &conversation, "surface").len(), 2);
    assert_eq!(
        records(&files, &conversation, "requests")[0]["request_id"],
        serde_json::json!(snapshot.request_id)
    );
    assert_eq!(records(&files, &conversation, "requests").len(), 1);
    assert_eq!(
        records(&files, &child, "messages"),
        [] as [serde_json::Value; 0]
    );
    let all = files
        .values()
        .map(|b| String::from_utf8_lossy(b))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains(secret_text));
    for excluded in [
        "EXCLUDED_AFTER_CUT",
        "CHILD_AFTER_CUT",
        "INFRASTRUCTURE_SECRET",
    ] {
        assert!(!all.contains(excluded));
    }
}

#[tokio::test]
async fn archive_enumerates_more_than_256_unique_settled_references() {
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let root = ArtifactStore::session_root(&catalog.database_path(&session));
    let artifacts = ArtifactStore::new(conversation.clone(), root).unwrap();
    let mut message = user("many-artifacts", "retained");
    if let MessageBlock::User(user) = &mut message {
        for i in 1..=257u16 {
            user.content.push(UserContentBlock::File(
                crate::message::content::FileReference {
                    artifact_id: artifacts.put_bounded(&i.to_le_bytes()).unwrap(),
                    name: None,
                    mime_type: None,
                    description: None,
                },
            ));
        }
    }
    store.append_canonical(&message).unwrap();
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    let manifest: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 257);
    for i in 1..=257u16 {
        assert_eq!(
            files[&format!("artifacts/{conversation}/artifact_{i}/content")],
            i.to_le_bytes()
        );
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Artifact identity, streaming and failure lifecycle.
async fn archive_streams_deduplicated_large_artifact_and_rejects_missing_bytes() {
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let root = ArtifactStore::session_root(&catalog.database_path(&session));
    let artifacts = ArtifactStore::new(conversation.clone(), &root).unwrap();
    let id = artifacts.create_artifact().unwrap();
    let mut writer = artifacts.open_writer(&id).unwrap();
    let mut seed = 0x1234_5678_u32;
    let block: Vec<u8> = (0..65536)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed.to_le_bytes()[0]
        })
        .collect();
    for _ in 0..64 {
        writer.write_all(&block).unwrap();
    }
    let reference = UserContentBlock::File(crate::message::content::FileReference {
        artifact_id: id.clone(),
        name: Some("large.bin".into()),
        mime_type: None,
        description: None,
    });
    let mut message = user("artifact-user", "retained");
    if let MessageBlock::User(user) = &mut message {
        user.content.extend([reference.clone(), reference]);
    }
    store.append_canonical(&message).unwrap();
    assert_eq!(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .err()
            .unwrap(),
        crate::session_archive::SessionArchivePrepareError::ArtifactUnavailable,
        "an unsealed artifact is not historical bytes"
    );
    writer.finish().unwrap();
    let cut =
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap();
    let mut streaming = cut.stream();
    let mut received = 0;
    while received < 8 * crate::session_archive::CHUNK_BYTES {
        received += streaming.recv().await.unwrap().unwrap().len();
    }
    // Incompressible artifact bytes have started; cancel waits for the native
    // reader/container worker to exit, including a capacity-blocked writer.
    streaming.cancel().await;
    let cut =
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap();
    let files = decode(cut).await;
    assert_eq!(
        files.keys().filter(|k| k.starts_with("artifacts/")).count(),
        1
    );
    assert_eq!(
        files[&format!("artifacts/{conversation}/{id}/content")],
        block.repeat(64)
    );
    let cut =
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(root.join(format!("{id}.bin")))
        .unwrap()
        .set_len(1)
        .unwrap();
    let mut damaged = cut.stream();
    let mut failed = false;
    while let Some(result) = damaged.recv().await {
        if result.is_err() {
            failed = true;
            break;
        }
    }
    assert!(
        failed,
        "post-preflight artifact corruption cannot become successful EOF"
    );
    fs::remove_file(root.join(format!("{id}.bin"))).unwrap();
    assert!(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .is_err()
    );
}

#[test]
fn archive_missing_required_child_and_cancellation_fail_preparation() {
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let child = super::deletion_tests::child(directory.path(), &store, 1, false);
    fs::remove_dir_all(catalog.allocation_path(&session, &child)).unwrap();
    assert!(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .is_err()
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        SessionArchiveProducer::prepare(directory.path(), &session, &cancelled)
            .err()
            .unwrap(),
        crate::session_archive::SessionArchivePrepareError::Cancelled
    );
}

struct GatedWriter {
    reached: Option<tokio::sync::oneshot::Sender<()>>,
    proceed: std::sync::mpsc::Receiver<()>,
    bytes: Vec<u8>,
}
impl Write for GatedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Some(reached) = self.reached.take() {
            reached.send(()).unwrap();
            self.proceed.recv().unwrap();
        }
        self.bytes.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn archive_request_projection_excludes_infrastructure_and_preserves_authored_history() {
    use crate::message::types::{AssistantContentBlock, AssistantMessageBlock, ReasoningBlock};
    use crate::model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
    use crate::runtime::continuation::{AnthropicContinuation, ProviderContinuationState};
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(
        &catalog,
        &[user(
            "authored",
            "Please analyze the literal string Authorization: Bearer AUTHORED_TEXT_SECRET",
        )],
    );
    let store = store_for(&catalog, &session, &conversation);
    let private = |secret: &str| {
        Some(ProviderContinuationState::Anthropic(
            AnthropicContinuation {
                opaque: serde_json::json!(secret).into(),
            },
        ))
    };
    store
        .append_canonical(&MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("reasoning"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: Some("AUTHORED_REASONING_SECRET".into()),
                provider_state: private("ARCHIVE_REASONING_SECRET"),
            })],
        }))
        .unwrap();
    let status_id = MessageId::new("archive-safe-status");
    let mut snapshot = todo_status_start_snapshot(
        store.load_head().unwrap().revision.next(),
        status_id.clone(),
        ContributionEmission {
            key: "active_actionable".into(),
            fingerprint: "safe".into(),
        },
    );
    snapshot.invocation.request_params = serde_json::from_value(serde_json::json!({
        "temperature":0.25, "api_key":"ARCHIVE_PROVIDER_SECRET",
        "authorization":"Bearer ARCHIVE_AUTH_SECRET", "executor_env":"ARCHIVE_EXECUTOR_SECRET",
        "some_unknown_future_secret_key":"ARCHIVE_UNKNOWN_SECRET"
    }))
    .unwrap();
    // The inspection request's opaque continuation belongs to a distinct
    // actual started request and its committed output, not arbitrary history.
    let history = store.load_canonical().unwrap();
    let mut prior = snapshot.clone();
    prior.canonical_frontier =
        crate::context::resources::LedgerFrontier(store.load_head().unwrap().revision.get());
    prior.identity.turn = crate::runtime::identity::TurnId::new("archive-source");
    prior.request_id = prior.identity.request_id();
    prior.provisional_message_id = prior.identity.provisional_message_id();
    prior.request_context_ids.clear();
    prior.contributions.clear();
    prior.history_cut = store.projected_history().unwrap().cut;
    prior
        .freeze_input(
            &conversation,
            &crate::model::ModelRequest {
                prompt_fallback_authorization:
                    crate::model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                images: crate::model::images::ResolvedImages::new(),
                invocation: prior.invocation.clone(),
                messages: crate::model::input::canonical_input(&history).into(),
                tools: prior.tool_definitions.clone(),
                effective_system_prompt: prior.effective_system_prompt.clone(),
                continuation: None,
                continuation_source: None,
            },
        )
        .unwrap();
    store
        .commit_model_turn_start(&[], &prior, Utc::now())
        .unwrap();
    let output = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: prior.provisional_message_id.clone(),
        content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
            origin: None,
            text: None,
            provider_state: private("ARCHIVE_CONTINUATION_SECRET"),
        })],
    });
    store.append_canonical(&output).unwrap();
    snapshot.canonical_frontier =
        crate::context::resources::LedgerFrontier(store.load_head().unwrap().revision.next().get());
    snapshot.continuation = private("ARCHIVE_CONTINUATION_SECRET");
    let source =
        crate::runtime::continuation::AcceptedOutputContinuationSource::from_accepted_output(
            prior.request_id,
            &conversation,
            crate::model::SelectedModelInput::from(crate::model::input::canonical_input(&history))
                .semantic_fingerprint(),
            &output,
        )
        .unwrap();
    let mut input = crate::model::input::canonical_input(&history);
    input.push(crate::model::ModelInputMessage::Canonical(output));
    input.push(crate::model::ModelInputMessage::Canonical(todo_status(
        status_id.as_str(),
    )));
    snapshot.history_cut = store.projected_history().unwrap().cut;
    snapshot
        .freeze_input(
            &conversation,
            &crate::model::ModelRequest {
                prompt_fallback_authorization:
                    crate::model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                continuation_source: Some(source),
                images: crate::model::images::ResolvedImages::new(),
                invocation: snapshot.invocation.clone(),
                messages: input.into(),
                tools: snapshot.tool_definitions.clone(),
                effective_system_prompt: snapshot.effective_system_prompt.clone(),
                continuation: snapshot.continuation.clone(),
            },
        )
        .unwrap();
    let receipt = store
        .commit_model_turn_start(&[todo_status(status_id.as_str())], &snapshot, Utc::now())
        .unwrap();
    let mut event = receipt.started;
    event.sequence = 0;
    event.event_id = crate::runtime::identity::EventId::new("safe-model-failed");
    event.event = crate::events::types::RuntimeEvent::ModelRequestFailed {
        owner: crate::model::ModelRequestOwner::Agent {
            identity: snapshot.identity.clone(),
        },
        request_id: snapshot.request_id.clone(),
        error: ModelError {
            kind: ModelErrorKind::Authentication,
            message: "ARCHIVE_PROVIDER_DIAGNOSTIC_SECRET".into(),
            provider_code: Some("ARCHIVE_PROVIDER_CODE_SECRET".into()),
            retry_disposition: ModelRetryDisposition::Never,
            retry_after_ms: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
        usage: None,
        generation: None,
    };
    store.append_event(event).unwrap();
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    let all = files
        .values()
        .map(|v| String::from_utf8_lossy(v))
        .collect::<Vec<_>>()
        .join("\n");
    for secret in [
        "ARCHIVE_PROVIDER_SECRET",
        "ARCHIVE_AUTH_SECRET",
        "ARCHIVE_EXECUTOR_SECRET",
        "ARCHIVE_UNKNOWN_SECRET",
        "ARCHIVE_CONTINUATION_SECRET",
        "ARCHIVE_REASONING_SECRET",
        "ARCHIVE_PROVIDER_DIAGNOSTIC_SECRET",
        "ARCHIVE_PROVIDER_CODE_SECRET",
    ] {
        assert!(!all.contains(secret), "leaked {secret}");
    }
    let messages = records(&files, &conversation, "messages");
    assert!(
        messages[0].to_string().contains(
            "Please analyze the literal string Authorization: Bearer AUTHORED_TEXT_SECRET"
        )
    );
    assert!(
        messages[1]
            .to_string()
            .contains("AUTHORED_REASONING_SECRET")
    );
    let requests = records(&files, &conversation, "requests");
    let request = requests
        .iter()
        .find(|request| request["request_id"] == serde_json::json!(snapshot.request_id))
        .unwrap();
    assert_eq!(
        request["invocation"]["request_options"],
        serde_json::json!({"temperature":0.25})
    );
    assert_eq!(request["invocation"]["omitted_option_count"], 4);
    assert!(request.get("continuation").is_none());
    assert!(request["invocation"].get("request_params").is_none());
    assert_eq!(
        request["request_id"],
        serde_json::json!(snapshot.request_id)
    );
    for secret in [
        "ARCHIVE_PROVIDER_DIAGNOSTIC_SECRET",
        "ARCHIVE_PROVIDER_CODE_SECRET",
    ] {
        assert!(!all.contains(secret), "leaked {secret}");
    }
}

fn claim_child(
    parent: &SqliteConversationStore,
    child: &ConversationId,
) -> Result<(), crate::durable::ConversationStoreError> {
    use crate::runtime::identity::{AgentId, SubagentId};
    let subagent = SubagentId::for_conversation(parent.conversation_id(), 1);
    let (event, authority) = crate::local_runtime::session::tests::deletion_tests::admit_agent(
        crate::runtime::subagent::ownership_event(
            &crate::runtime::identity::AgentId::new("agent-parent"),
            parent.conversation_id(),
            &subagent,
            &AgentId::new("duplicate-owner"),
            child,
            Some(&rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap()),
            &crate::runtime::subagent::AgentActivationOrigin::CreationTool {
                invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("duplicate-call"),
                },
            },
            &crate::runtime::subagent::SubagentName::parse("explore").unwrap(),
            serde_json::from_value::<String>(serde_json::json!("sha256:definition")).unwrap(),
            serde_json::from_value::<String>(serde_json::json!(format!(
                "sha256:{}",
                "a".repeat(64)
            )))
            .unwrap(),
            crate::events::types::SubagentOwnershipKind::Normal,
            &std::path::PathBuf::from("/authored/workspace"),
            Utc::now(),
        ),
    );
    parent.append_agent_admission(event, &authority).map(|_| ())
}

fn assert_ownership_rejected_before_archive_capture(root: &std::path::Path, session: &SessionId) {
    assert_eq!(
        SessionArchiveProducer::prepare_inner(root, session, &CancellationToken::new(), || {
            panic!("ambiguous ownership reached archive cut capture");
        })
        .err()
        .unwrap(),
        crate::session_archive::SessionArchivePrepareError::CorruptAuthority,
    );
    assert!(
        crate::local_runtime::session_deletion::DeletionTargetSnapshot::inspect(root, session)
            .is_err()
    );
}

#[test]
fn archive_global_ownership_rejects_same_child_across_sessions_before_cut() {
    let (root, mut catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let child = super::deletion_tests::child(root.path(), &store, 1, false);
    let other = catalog.prepare_session(&state(), &[]).unwrap();
    catalog
        .publish_session(&other, SessionNodeOrigin::New)
        .unwrap();
    let other_store = store_for(&catalog, &other.session_id, &other.conversation_id);
    claim_child(&other_store, &child).unwrap();
    let foreign_path = catalog.allocation_path(&other.session_id, &child);
    fs::create_dir_all(&foreign_path).unwrap();
    SqliteConversationStore::open(child.clone(), &catalog.database_path(&other.session_id))
        .unwrap()
        .initialize(&[])
        .unwrap();
    for selected in [&session, &other.session_id] {
        assert_ownership_rejected_before_archive_capture(root.path(), selected);
    }
    // Ambiguity still wins if traversal sees an unavailable allocation first.
    fs::remove_dir_all(foreign_path).unwrap();
    for selected in [&session, &other.session_id] {
        assert_ownership_rejected_before_archive_capture(root.path(), selected);
    }
}

#[test]
fn archive_global_ownership_rejects_two_parents_and_cycles_before_cut() {
    let (root, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let first = super::deletion_tests::child(root.path(), &store, 1, false);
    let second = super::deletion_tests::child(root.path(), &store, 2, false);
    let first_store = store_for(&catalog, &session, &first);
    let second_store = store_for(&catalog, &session, &second);
    let shared = super::deletion_tests::child(root.path(), &first_store, 1, false);
    assert!(claim_child(&second_store, &shared).is_err());
    assert!(
        SessionArchiveProducer::prepare(root.path(), &session, &CancellationToken::new()).is_ok()
    );

    let (root, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let store = store_for(&catalog, &session, &conversation);
    let child = super::deletion_tests::child(root.path(), &store, 1, false);
    claim_child(&store_for(&catalog, &session, &child), &conversation).unwrap();
    assert_ownership_rejected_before_archive_capture(root.path(), &session);
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Real durable events across every Journal status carrier.
async fn archive_tool_status_diagnostics_are_excluded_but_canonical_tool_history_is_exact() {
    use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
    use crate::runtime::identity::EventId;
    use crate::tools::invocation::NativeInvocationFact;
    use crate::tools::types::{ToolInvocationId, ToolResultContent};
    let authored = "AUTHORED_TOOL_TEXT_SECRET /tmp/user-visible/example /home/user/project Authorization: Bearer AUTHORED_VALUE";
    let mut history = source_history();
    let MessageBlock::Tool(tool) = &mut history[2] else {
        panic!("Tool fixture")
    };
    std::sync::Arc::make_mut(&mut tool.result).status = ToolExecutionStatus::Failed {
        error: authored.into(),
    };
    std::sync::Arc::make_mut(&mut tool.result).content = vec![ToolResultContent::Text(TextBlock {
        text: authored.into(),
    })];
    let canonical_tool = serde_json::to_value(&history[2]).unwrap();
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &history);
    let store = store_for(&catalog, &session, &conversation);
    let mut node = crate::runtime::workflow::test_instance("archive-test", "implement");
    node.block.run.conversation_id = conversation.clone();
    let mut markers = vec!["ARCHIVE_WORKFLOW_OUTER_DIAGNOSTIC".to_owned()];
    for family in ["NATIVE", "WORKFLOW_FAILED", "TOOL_COMPLETED"] {
        for kind in ["FAILED", "DENIED", "UNKNOWN"] {
            let marker = format!("ARCHIVE_{family}_{kind}_DIAGNOSTIC");
            let status = match kind {
                "FAILED" => ToolExecutionStatus::Failed {
                    error: marker.clone(),
                },
                "DENIED" => ToolExecutionStatus::Denied {
                    reason: marker.clone(),
                },
                "UNKNOWN" => ToolExecutionStatus::OutcomeUnknown {
                    detail: marker.clone(),
                },
                _ => unreachable!(),
            };
            markers.push(marker);
            let event = match family {
                "NATIVE" => RuntimeEvent::NativeToolInvocation {
                    invocation_id: ToolInvocationId::Workflow {
                        node: Box::new(node.clone()),
                        retry: 0,
                    },
                    tool_id: ToolId::new("tool-test"),
                    fact: NativeInvocationFact::Completed {
                        status,
                        result: None,
                    },
                },
                "WORKFLOW_FAILED" => RuntimeEvent::WorkflowFailed {
                    workflow_id: node.block.definition.workflow_id.clone(),
                    run_id: node.block.run.clone(),
                    diagnostic: "ARCHIVE_WORKFLOW_OUTER_DIAGNOSTIC".into(),
                    status,
                },
                "TOOL_COMPLETED" => RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new("source-call"),
                    tool_id: ToolId::new("tool-test"),
                    result: ToolExecutionResult {
                        todo_effects: Vec::new(),
                        deliveries: Vec::new(),
                        status,
                        content: vec![ToolResultContent::Text(TextBlock {
                            text: authored.into(),
                        })],
                        duration_ms: 42,
                        exit_code: Some(7),
                        artifacts: Vec::new(),
                        truncation: None,
                        workflow: None,
                        managed_output: None,
                    }
                    .into(),
                },
                _ => unreachable!(),
            };
            store
                .append_event(RuntimeEventEnvelope {
                    tool_occurrence: None,
                    observation: None,
                    event_id: EventId::new(format!("{family}-{kind}")),
                    sequence: 0,
                    conversation_id: conversation.clone(),
                    attempt_id: None,
                    turn_id: None,
                    timestamp: Utc::now(),
                    event,
                })
                .unwrap();
        }
    }
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    for bytes in files.values() {
        let text = String::from_utf8_lossy(bytes);
        for marker in &markers {
            assert!(!text.contains(marker), "leaked {marker}");
        }
    }
    let messages = records(&files, &conversation, "messages");
    assert_eq!(
        messages[2], canonical_tool,
        "canonical content and failure feedback remain exact"
    );
    assert_eq!(messages[2]["result"]["content"][0]["text"], authored);
    assert!(!files.contains_key(&format!("sessions/{conversation}/journal.jsonl")));
}

#[tokio::test]
async fn archive_managed_output_projects_journal_but_preserves_canonical_tool() {
    use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
    use crate::runtime::identity::EventId;
    use crate::tools::types::ManagedOutputContinuation as Continuation;

    let locator = std::path::PathBuf::from("/home/user/project/tool-output/result.txt");
    let partial_diagnostic = "AUTHORED_OR_CANONICAL_MANAGED_OUTPUT_DETAIL";
    let unavailable_diagnostic = "ARCHIVE_MANAGED_UNAVAILABLE_DIAGNOSTIC";
    let partial = Continuation::Partial {
        locator: locator.clone(),
        diagnostic: partial_diagnostic.into(),
    };
    let mut history = source_history();
    let MessageBlock::Tool(tool) = &mut history[2] else {
        panic!("Tool fixture")
    };
    std::sync::Arc::make_mut(&mut tool.result).managed_output = Some(Box::new(partial.clone()));
    let original_result = tool.result.clone();
    let canonical_tool = serde_json::to_value(&history[2]).unwrap();
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &history);
    let store = store_for(&catalog, &session, &conversation);
    let continuations = [
        Continuation::Complete {
            locator: locator.clone(),
        },
        partial,
        Continuation::Unavailable {
            diagnostic: unavailable_diagnostic.into(),
        },
    ];
    for (index, continuation) in continuations.into_iter().enumerate() {
        let mut result = original_result.clone();
        std::sync::Arc::make_mut(&mut result).managed_output = Some(Box::new(continuation));
        store
            .append_event(RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: EventId::new(format!("managed-output-{index}")),
                sequence: 0,
                conversation_id: conversation.clone(),
                attempt_id: None,
                turn_id: None,
                timestamp: Utc::now(),
                event: RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new("source-call"),
                    tool_id: ToolId::new("tool-test"),
                    result,
                },
            })
            .unwrap();
    }
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    let messages = records(&files, &conversation, "messages");
    assert_eq!(
        messages[2], canonical_tool,
        "canonical continuation remains exact"
    );
    assert_eq!(
        messages[2]["result"]["managed_output"]["diagnostic"],
        partial_diagnostic
    );
    // The Partial diagnostic intentionally survives in canonical history; the
    // archive no longer exports a Journal authority that could leak it.
    assert!(!files.contains_key(&format!("sessions/{conversation}/journal.jsonl")));
}

#[tokio::test]
async fn private_agent_authority_never_enters_archive_or_lineage_copy() {
    let (directory, mut catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[user("input", "authored")]);
    let parent = store_for(&catalog, &session, &conversation);
    let child = super::deletion_tests::child(directory.path(), &parent, 1, false);
    let agent = crate::runtime::identity::AgentId::new(format!("agent-{child}"));
    let database = catalog.database_path(&session);
    let private = rusqlite::Connection::open(database).unwrap();
    private.execute(
        "UPDATE document_revisions SET content=replace(content, 'fixture', 'ARCHIVE_PRIVATE_AUTHORITY_CANARY') WHERE kind='authority'",
        [],
    ).unwrap();
    assert_eq!(
        parent.load_agent_authority(&agent).unwrap().authority["resolved"]["instructions"]
            .as_str()
            .unwrap(),
        "ARCHIVE_PRIVATE_AUTHORITY_CANARY"
    );
    drop(private);
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    for (name, bytes) in &files {
        assert!(
            !String::from_utf8_lossy(bytes).contains("ARCHIVE_PRIVATE_AUTHORITY_CANARY"),
            "private authority leaked in {name}"
        );
        assert!(!name.contains("authority"));
    }
    let fork = prepare_archive_fixture_fork(&catalog, &parent);
    catalog
        .publish_session(&fork, SessionNodeOrigin::New)
        .unwrap();
    let copied = store_for(&catalog, &fork.session_id, &fork.conversation_id);
    assert!(
        copied.load_agent_authority(&agent).is_err(),
        "history copy grants no executable child authority"
    );
    assert_eq!(
        copied.read_events(None, 256).unwrap().events,
        [] as [crate::events::types::RuntimeEventEnvelope; 0]
    );
}

fn prepare_archive_fixture_fork(
    catalog: &SessionCatalog,
    store: &SqliteConversationStore,
) -> PreparedLineage {
    let boundary = MessageId::new("archive-fork-boundary");
    store
        .append_canonical(&user(boundary.as_str(), "fork boundary"))
        .unwrap();
    let cut = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    catalog
        .prepare_fork_session(&state(), &cut, &boundary, super::super::LineageSide::Before)
        .unwrap()
        .0
}

#[tokio::test]
async fn archive_terminal_only_inherited_turn_survives_reopen_and_repeated_lineage() {
    inherited_turn_archive(false).await;
}

#[tokio::test]
async fn archive_message_backed_incomplete_at_cut_stays_frozen_after_source_terminal() {
    inherited_turn_archive(true).await;
}

#[allow(clippy::too_many_lines)] // Ordered native commits, two real lineage copies and decoded ZIP assertions.
async fn inherited_turn_archive(member: bool) {
    use crate::durable::reading::{ConversationTurnId, InheritedTurnOutcome};
    use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
    use crate::runtime::identity::{AttemptId, EventId};
    let (directory, mut catalog, _) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[user("input", "input")]);
    let store = store_for(&catalog, &session, &conversation);
    let origin = ConversationTurnId {
        conversation_id: conversation.clone(),
        attempt_id: AttemptId::new("archive-source-attempt"),
    };
    let started_at = chrono::DateTime::parse_from_rfc3339("2026-09-01T01:02:03Z")
        .unwrap()
        .with_timezone(&Utc);
    let ended_at = started_at + chrono::Duration::seconds(7);
    let event = |kind, timestamp| RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!(
            "archive-turn-{}",
            store.presentation_frontier().unwrap() + 1
        )),
        sequence: 0,
        conversation_id: conversation.clone(),
        attempt_id: Some(origin.attempt_id.clone()),
        turn_id: None,
        timestamp,
        event: kind,
    };
    store
        .append_event(event(
            RuntimeEvent::AttemptStarted {
                attempt_id: origin.attempt_id.clone(),
            },
            started_at,
        ))
        .unwrap();
    if member {
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("retained"),
                    content: vec![AssistantContentBlock::Text(TextBlock {
                        text: "retained at the cut".into(),
                    })],
                }),
                event(
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: MessageId::new("retained"),
                    },
                    started_at,
                ),
            )
            .unwrap();
    } else {
        store
            .append_event(event(
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: origin.attempt_id.clone(),
                },
                ended_at,
            ))
            .unwrap();
    }
    let expected_outcome = if member {
        InheritedTurnOutcome::IncompleteAtCut
    } else {
        InheritedTurnOutcome::TimedOut
    };
    let mut prepared = prepare_archive_fixture_fork(&catalog, &store);
    catalog
        .publish_session(&prepared, SessionNodeOrigin::New)
        .unwrap();
    // Destination exists before the source terminal commit. No timing race or sleep.
    if member {
        store
            .append_event(event(
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: origin.attempt_id.clone(),
                },
                ended_at,
            ))
            .unwrap();
        assert_eq!(
            store
                .read_lineage_cut(store.load_head().unwrap().revision)
                .unwrap()
                .turns[0]
                .outcome,
            InheritedTurnOutcome::TimedOut
        );
    }
    let source_before = store.conversation_read_cut().unwrap();
    let source_events = store.read_events(None, 64).unwrap().events;
    for copy in 0..2 {
        // Opening the persisted destination proves provenance survives reopen.
        let destination = SqliteConversationStore::open(
            prepared.conversation_id.clone(),
            &prepared.database_path,
        )
        .unwrap();
        let frozen = destination
            .read_lineage_cut(destination.load_head().unwrap().revision)
            .unwrap();
        assert_eq!(frozen.turns.len(), 1);
        let turn = &frozen.turns[0];
        assert_eq!(turn.id, origin);
        assert_eq!(turn.outcome, expected_outcome);
        assert_eq!(turn.started_at, Some(started_at));
        assert_eq!(turn.ended_at, (!member).then_some(ended_at));
        assert_eq!(turn.process_message_ids.len(), usize::from(member));
        if member {
            assert_eq!(
                turn.process_message_ids[0],
                crate::conversation::message_id_of(&frozen.canonical[1])
            );
            assert!(turn.preceding_message_id.is_none());
        } else {
            assert_eq!(
                turn.preceding_message_id,
                Some(crate::conversation::message_id_of(&frozen.canonical[0]))
            );
        }
        let before = destination.conversation_read_cut().unwrap();
        let cut = SessionArchiveProducer::prepare(
            directory.path(),
            &prepared.session_id,
            &CancellationToken::new(),
        )
        .unwrap();
        let files = decode(cut).await;
        for name in [
            "journal",
            "generations",
            "auxiliary_audit",
            "inherited_responses",
            "inherited_turns",
        ] {
            assert!(
                !files.contains_key(&format!(
                    "sessions/{}/{name}.jsonl",
                    prepared.conversation_id
                )),
                "{name}"
            );
        }
        // Request inspection stays in the archive; a lineage destination owns
        // no request of its own, so its stream is present and empty.
        assert_eq!(
            records(&files, &prepared.conversation_id, "requests"),
            [] as [serde_json::Value; 0]
        );
        let manifest: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        assert!(manifest["schemas"].get("auxiliary_audit").is_none());
        assert!(manifest["schemas"].get("inherited_turns").is_none());
        assert!(
            manifest["conversations"][0]["frontiers"]
                .get("bootstrap")
                .is_none()
        );
        assert_eq!(manifest["artifacts"], serde_json::json!([]));
        assert!(!files.keys().any(|name| name.starts_with("artifacts/")));
        assert_eq!(destination.conversation_read_cut().unwrap(), before);
        assert_eq!(
            destination.read_events(None, 64).unwrap().events,
            [] as [crate::events::types::RuntimeEventEnvelope; 0]
        );
        assert_eq!(
            destination
                .read_request_snapshots(None, 64)
                .unwrap()
                .snapshots,
            [] as [crate::model::snapshot::RequestSnapshot; 0]
        );
        if copy == 0 {
            let next = prepare_archive_fixture_fork(&catalog, &destination);
            catalog
                .publish_session(&next, SessionNodeOrigin::New)
                .unwrap();
            prepared = next;
        }
    }
    assert_eq!(store.conversation_read_cut().unwrap(), source_before);
    assert_eq!(store.read_events(None, 64).unwrap().events, source_events);
}

#[tokio::test]
async fn lossy_archive_reports_missing_old_encrypted_input_without_invalidating_current_checkpoint()
{
    let (directory, catalog, _) = open_catalog();
    let (conversation, session, _) =
        append_history(&catalog, &[user("old-user", "historical input")]);
    let store = store_for(&catalog, &session, &conversation);
    store.append_canonical(&MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("old-native"),
        content: vec![AssistantContentBlock::Reasoning(crate::message::types::ReasoningBlock {
            origin: None,
            text: None,
            provider_state: Some(crate::runtime::continuation::ProviderContinuationState::OpenAiResponses(
                crate::runtime::continuation::OpenAiResponsesContinuation::Stateless {
                    items: vec![serde_json::json!({"type":"reasoning", "id":"rs-old", "encrypted_content":"OLD_ENCRYPTED_INPUT_BYTES"})].into(),
                },
            )),
        })],
    })).unwrap();
    let mut old = todo_status_start_snapshot(
        store.load_head().unwrap().revision,
        MessageId::new("unused-context"),
        ContributionEmission {
            key: "unused".into(),
            fingerprint: "unused".into(),
        },
    );
    old.request_context_ids.clear();
    old.contributions.clear();
    old.invocation.protocol = ModelProtocol::OpenAiResponses;
    old.invocation.compat.responses_storage =
        crate::model::catalog::ResponsesStorageMode::Stateless;
    freeze_session_test_input(&store, &mut old, &[]);
    let receipt = store
        .commit_model_turn_start(&[], &old, Utc::now())
        .unwrap();
    let mut terminal = receipt.started;
    terminal.event_id = crate::runtime::identity::EventId::new("old-terminal");
    terminal.sequence = 0;
    terminal.event = crate::events::RuntimeEvent::ModelRequestCompleted {
        owner: crate::model::ModelRequestOwner::Agent {
            identity: old.identity.clone(),
        },
        request_id: old.request_id.clone(),
        finish_reason: crate::model::ModelFinishReason::Stop,
        usage: None,
        generation: None,
    };
    store.append_event(terminal).unwrap();
    store
        .commit_projection(
            crate::scripted_suites::support::context::checkpoint_commit_fixture(
                &store,
                crate::scripted_suites::support::context::checkpoint_fixture(
                    &store,
                    "current",
                    2,
                    "complete current summary",
                ),
                None,
            ),
        )
        .unwrap();
    let current = store.projected_history().unwrap();
    let exact = store.reconstruct_model_request(&old.request_id).unwrap();
    assert!(
        serde_json::to_string(&exact)
            .unwrap()
            .contains("OLD_ENCRYPTED_INPUT_BYTES")
    );
    let files = decode(
        SessionArchiveProducer::prepare(directory.path(), &session, &CancellationToken::new())
            .unwrap(),
    )
    .await;
    let old_export = records(&files, &conversation, "requests");
    assert_eq!(old_export.len(), 1);
    assert_eq!(old_export[0]["exact_reconstruction"], false);
    assert!(
        old_export[0]["missing_input_components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains("native"))
    );
    assert!(
        !files
            .values()
            .any(|bytes| String::from_utf8_lossy(bytes).contains("OLD_ENCRYPTED_INPUT_BYTES"))
    );
    assert_eq!(
        store.projected_history().unwrap(),
        current,
        "lossy inspection does not invalidate independently complete active authority"
    );
    assert_eq!(
        store.reconstruct_model_request(&old.request_id).unwrap(),
        exact
    );
}
