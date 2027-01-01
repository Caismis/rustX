//! `SQLite` durability and recovery boundary tests.
//!
//! Every suite here speaks to the real file-backed durable authority. The
//! crash boundary is a store `drop` and the reopen is a
//! `Session::open`; recovery classification runs the real
//! recovery pipeline. There is no sleep, no timer, and no timing assumption:
//! an exact committed prefix is the synchronization.
//!
//! These suites prove the store/recovery contract at the `SQLite` boundary.
//! The Agent-Loop-facing halves of the same invariants (publication
//! coalescing, interaction settlement, terminal uniqueness) are owned by the
//! in-crate scripted suites and are not re-proven here.

#![allow(clippy::too_many_lines)]

mod interaction_audit;
#[path = "../common/launch.rs"]
mod launch_fixture;
mod pending_inbound;
mod publication;
mod recovery;
mod transcript_history;

#[path = "../common/identity.rs"]
mod identity_fixture;

#[path = "../common/agent_authority.rs"]
mod agent_authority;

fn audit_id(
    attempt: &rustx::runtime::identity::AttemptId,
    ordinal: u64,
) -> rustx::runtime::identity::InteractionId {
    rustx::runtime::identity::InteractionId::new(format!("{attempt}-interaction-{ordinal}"))
}

fn checkpoint(
    store: &rustx_session::Session,
    id: &str,
    retired: usize,
    text: &str,
) -> rustx_session::projection::ProjectionCommitReceipt {
    use rustx_model::context::checkpoint::{
        CheckpointCandidate, CheckpointItem, CheckpointMessage,
    };
    use rustx_model::projected::{
        CanonicalMessageRef, CheckpointSourceRef, DerivedModelMessage, ProjectedMessage,
        SemanticTransformation,
    };
    let history = store.projected_history().unwrap();
    assert!(retired <= history.messages.len());
    let mut items = vec![CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock { text: text.into() },
                )],
                source: rustx_transcript::message::types::UserSource::Runtime,
                kind: rustx_model::projected::ProjectedUserKind::Message,
                timestamp: None,
            },
            sources: history
                .messages
                .iter()
                .take(retired)
                .filter_map(|m| m.as_canonical())
                .map(|m| CanonicalMessageRef::of(store.conversation_id(), m))
                .collect(),
            checkpoint_sources: store
                .projection_head()
                .unwrap()
                .filter(|_| {
                    history
                        .messages
                        .iter()
                        .take(retired)
                        .any(|m| matches!(m, rustx_model::input::ModelInputMessage::Derived(_)))
                })
                .map(|p| CheckpointSourceRef {
                    conversation_id: store.conversation_id().clone(),
                    checkpoint_id: p.candidate.checkpoint_id,
                    content_digest: p.fingerprint,
                })
                .into_iter()
                .collect(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: vec![],
        result_call: None,
    }];
    let checkpoint = store.projection_head().unwrap();
    items.extend(
        history
            .checkpoint_items(checkpoint.as_ref())
            .unwrap()
            .into_iter()
            .skip(retired),
    );
    let operation_id =
        rustx::runtime::identity::CompactionOperationId::new(format!("operation:{id}"));
    store
        .commit_projection(rustx_session::projection::ProjectionCommitInput {
            direct: rustx_session::DirectDeclarations::default(),
            code_mode: None,
            prefix_proof: None,
            grant: rustx_transcript::runtime::cancellation::CancellationSignal::new()
                .authorize_compaction_commit(operation_id.clone())
                .unwrap(),
            operation_id,
            candidate: CheckpointCandidate {
                prefix_coverage: None,
                checkpoint_id: rustx::runtime::identity::CheckpointId::new(id),
                expected_head: history.cut.checkpoint_id,
                read_cut: store.compaction_resource_cut().unwrap(),
                base_frontier: history.cut.ledger,
                items: items.try_into().unwrap(),
                summary_metadata: None,
                summary_generation: None,
            },
            owner: store.projection_owner(None).unwrap(),
            tokens_before: rustx_transcript::runtime::types::TokenMeasurement {
                input_tokens: 20,
                source: rustx_transcript::runtime::types::TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 4,
            occupancy: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
        })
        .unwrap()
}

fn freeze_request(store: &rustx_session::Session, snapshot: &mut rustx::model::RequestSnapshot) {
    let history = store.projected_history().unwrap();
    snapshot.history_cut = history.cut;
    snapshot
        .freeze_input(
            store.conversation_id(),
            &rustx_model::types::ModelRequest {
                prompt_fallback_authorization:
                    rustx_model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                messages: history.messages.clone(),
                images: rustx_model::images::ResolvedImages::new(),
                invocation: snapshot.invocation.clone(),
                tools: snapshot.tool_definitions.clone(),
                effective_system_prompt: snapshot.effective_system_prompt.clone(),
                continuation: snapshot.continuation.clone(),
                continuation_source: snapshot.continuation_source.clone(),
            },
        )
        .unwrap();
}
