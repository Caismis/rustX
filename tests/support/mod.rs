//! The fixtures of the in-crate scripted suites.
//!
//! The scripted [`ModelAdapter`](rustx::model::ModelAdapter) in [`fake`] and
//! the scripted [`ContextSummarizer`](rustx::context::ContextSummarizer) in
//! [`context`] are ordinary trait implementations, but binding either into a
//! real runtime object — [`model`] for a catalog binding,
//! [`runtime_client_fixture`] for a whole host — is only possible through a
//! seam that does not exist in the published API. Everything here is
//! therefore reachable only from the in-crate suites in [`super`], never
//! from an integration-test binary and never from a consumer of the library.
//!
//! Fixtures shared with the remaining integration-test binaries live in
//! [`super::common`] instead.

#![allow(dead_code)] // every helper is used only by some suites

use std::sync::{Arc, OnceLock};

use self::fake::FakeModel;
use rustx::agent::AgentExecutionRequest;
use rustx::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId};

pub(crate) mod audit;
pub(crate) mod context;
pub(crate) mod domain_controls;
pub(crate) mod fake;
pub(crate) mod model;
pub(crate) mod native_journal;
pub(crate) mod runtime_client_conformance;
pub(crate) mod runtime_client_fixture;
pub(crate) mod todo;

pub(crate) fn user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

pub(crate) fn request(model: &Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-a"),
        conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        attempt_id: AttemptId::new("attempt-1"),
        conversation: rustx::conversation::ConversationState::from_messages(vec![user(
            "msg-user-1",
            "go",
        )])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: attempt_model(model.clone(), "fake-model"),
    }
}

pub(crate) fn context_runtime(model: &Arc<FakeModel>) -> rustx::context::ContextRuntime {
    use rustx::context::{ContextRuntime, DefaultTokenEstimator};
    let estimator: Arc<dyn rustx::context::TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let snapshot = attempt_model(model.clone(), "fake-model");
    ContextRuntime::for_attempt(
        estimator,
        Some(rustx::context::AgentStatusEngine::default()),
        &snapshot,
        rustx::model::ModelTimeoutPolicy::default(),
        default_monotonic_clock(),
    )
    .expect("valid context runtime")
}

/// The isolated system-clock authority used by direct in-crate construction
/// fixtures that do not need a manually advanced deadline. Production code
/// never reaches this helper: composed runtime execution receives its clock
/// from `ConversationRuntime`.
pub(crate) fn default_monotonic_clock() -> Arc<dyn rustx::runtime::MonotonicClock> {
    static CLOCK: OnceLock<Arc<dyn rustx::runtime::MonotonicClock>> = OnceLock::new();
    Arc::clone(CLOCK.get_or_init(|| {
        Arc::new(rustx::runtime::SystemMonotonicClock::new())
            as Arc<dyn rustx::runtime::MonotonicClock>
    }))
}

/// The explicit default execution authority for direct in-crate execution
/// fixtures. The policy and clock are passed separately to context and Agent
/// Loop construction from this same helper, so a fixture cannot accidentally
/// create two elapsed-time authorities.
pub(crate) fn default_execution_policy() -> crate::agent::execution::AgentExecutionRuntimePolicy {
    crate::agent::execution::AgentExecutionRuntimePolicy {
        asynchronous: None,
        workspace_changes: None,
        model_timeout_policy: rustx::model::ModelTimeoutPolicy::default(),
        tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        monotonic_clock: default_monotonic_clock(),
        // A direct in-crate execution fixture owns no runtime resource
        // generation, so it hands out no subagent resolution authority.
        subagent_context: None,
        workflow_output: None,
        // Reminder/projection mode only. Tool authorization reads the
        // attempt lifecycle (`inert` / [`full_access_lifecycle`] are Full
        // Access; Plan fixtures must opt in).
        // Direct-loop fixtures start after mode initialization. Native
        // ConversationRuntime tests exercise first-context reminder admission.
        last_permission_reminder_mode: Some(crate::runtime::ApprovalMode::FullAccess),
        permission_task_message: None,
        recovered_permission_task_message: None,
        approval_mode: rustx::runtime::ApprovalMode::FullAccess,
    }
}

/// Non-interactive fixture lifecycle with Full Access pre-tool policy.
///
/// Equivalent to [`rustx::agent::AttemptLifecycle::inert`] after #544: both
/// authorize Full Access. Prefer this name at `AgentExecution` construction
/// sites so permission intent stays explicit.
#[must_use]
pub(crate) fn full_access_lifecycle() -> rustx::agent::AttemptLifecycle {
    rustx::agent::AttemptLifecycle::inert()
}

/// The immutable attempt model snapshot of a loop suite.
///
/// The binding is resolved through a real fixture catalog — explicit
/// endpoint, explicit credential, validated limits and capabilities — so a
/// loop suite exercises the same selection path production uses; only the
/// adapter behind it is scripted.
pub fn attempt_model(
    adapter: std::sync::Arc<dyn rustx::model::ModelAdapter>,
    model: &str,
) -> rustx::model::AttemptModelSnapshot {
    attempt_model_with_window(adapter, model, 10_000_000, 512)
}

/// A redacted attempt model view of one model reference.
///
/// Wire-contract suites need a well-formed `AttemptModelView` without
/// standing up a catalog binding: the value is protocol payload there, not a
/// resolution under test.
pub fn attempt_model_view(reference: &str) -> rustx::model::AttemptModelView {
    let capabilities = rustx::model::ModelCapabilities::text_only();
    let primary = rustx::model::ModelInvocationView {
        model: rustx::model::ModelRef::parse(reference).expect("a valid model reference"),
        protocol: rustx::model::ModelProtocol::OpenAiChatCompletions,
        context_window: 128_000,
        model_max_output_tokens: 4096,
        max_output_tokens: 4096,
        profile: None,
        request_params: rustx::model::RequestParams::new(),
        capabilities: capabilities.clone(),
        declared_capabilities: capabilities,
    };
    rustx::model::AttemptModelView {
        summary: rustx::model::AuxiliaryModelView::Session {
            effective: Box::new(primary.clone()),
        },
        primary,
    }
}

/// The attempt model snapshot of a loop suite with explicit limits.
pub fn attempt_model_with_window(
    adapter: std::sync::Arc<dyn rustx::model::ModelAdapter>,
    model: &str,
    context_window: u64,
    max_output_tokens: u32,
) -> rustx::model::AttemptModelSnapshot {
    use model::{FixtureModel, ScriptedAdapterFactory, fixture_session_model};
    let reference = format!("fixture/{model}");
    fixture_session_model(
        &[FixtureModel::text(
            &reference,
            rustx::model::ModelProtocol::OpenAiChatCompletions,
        )
        .with_context_window(context_window)
        .with_max_output_tokens(max_output_tokens)],
        &reference,
        &ScriptedAdapterFactory::new(adapter),
    )
    .snapshot()
    .unwrap()
}

/// Without uv, the shared prerequisite skips a boundary only where the
/// toolchain is optional; a present uv is returned in either mode.
#[test]
fn uv_prerequisite_skips_only_an_optional_toolchain() {
    use super::common::provider_emulator::uv_prerequisite;
    let directory = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([directory.path()]).unwrap();
    assert_eq!(uv_prerequisite(None, false, "fixture boundary"), None);
    assert_eq!(
        uv_prerequisite(Some(&path), false, "fixture boundary"),
        None
    );
    std::fs::write(directory.path().join("uv"), "").unwrap();
    for required in [false, true] {
        assert_eq!(
            uv_prerequisite(Some(&path), required, "fixture boundary"),
            Some(directory.path().join("uv"))
        );
    }
}

/// Where the toolchain is mandatory, a missing uv fails the boundary instead
/// of letting it pass unexercised.
#[test]
#[should_panic(
    expected = "RUSTX_REQUIRE_PROVIDER_EMULATOR is set but uv is not on PATH; fixture boundary cannot run"
)]
fn uv_prerequisite_fails_closed_when_required() {
    let directory = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([directory.path()]).unwrap();
    super::common::provider_emulator::uv_prerequisite(Some(&path), true, "fixture boundary");
}
