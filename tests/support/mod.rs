#![allow(dead_code)]

use std::sync::{Arc, OnceLock};

use self::fake::FakeModel;
use rustx::agent::AgentExecutionRequest;
use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId};
use rustx_transcript::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};

pub(crate) mod audit;
pub(crate) mod context;
pub(crate) mod domain_controls;
pub(crate) mod fake;
pub(crate) mod model;
pub(crate) mod native_journal;
pub(crate) mod session_view_conformance;
pub(crate) mod session_view_fixture;
pub(crate) mod todo;

pub(crate) fn user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(
            rustx_transcript::message::content::TextBlock {
                text: text.to_owned(),
            },
        )],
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
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![user(
            "msg-user-1",
            "go",
        )])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: attempt_model(model.clone(), "fake-model"),
    }
}

pub(crate) fn context_runtime(model: &Arc<FakeModel>) -> rustx::context::ContextRuntime {
    context_runtime_with_status(model, None)
}

pub(crate) fn context_runtime_with_status(
    model: &Arc<FakeModel>,
    status: Option<rustx::context::AgentStatusEngine>,
) -> rustx::context::ContextRuntime {
    use {rustx::context::ContextRuntime, rustx_host::tokens::DefaultTokenEstimator};
    let estimator: Arc<dyn rustx_host::tokens::TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let snapshot = attempt_model(model.clone(), "fake-model");
    ContextRuntime::for_attempt(
        estimator,
        status,
        &snapshot,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        default_monotonic_clock(),
    )
    .expect("valid context runtime")
}

pub(crate) fn default_monotonic_clock()
-> Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock> {
    static CLOCK: OnceLock<Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>> =
        OnceLock::new();
    Arc::clone(CLOCK.get_or_init(|| {
        Arc::new(rustx_transcript::runtime::monotonic::SystemMonotonicClock::new())
            as Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>
    }))
}

pub(crate) fn default_execution_policy() -> crate::agent::execution::AgentExecutionRuntimePolicy {
    crate::agent::execution::AgentExecutionRuntimePolicy {
        asynchronous: None,
        workspace_changes: None,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        monotonic_clock: default_monotonic_clock(),
        subagent_context: None,
        role: crate::runtime::ConversationRole::Root,
        last_permission_reminder_mode: Some(
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        ),
        permission_task_message: None,
        approval_mode:
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
    }
}

#[must_use]
pub(crate) fn full_access_lifecycle() -> rustx::agent::AttemptLifecycle {
    rustx::agent::AttemptLifecycle::full_access()
}

pub fn attempt_model(
    adapter: std::sync::Arc<dyn rustx_host::adapter::ModelAdapter>,
    model: &str,
) -> rustx::model::AttemptModelSnapshot {
    attempt_model_with_window(adapter, model, 10_000_000, 512)
}

pub fn attempt_model_view(reference: &str) -> rustx::model::AttemptModelView {
    let capabilities = rustx_model::capabilities::ModelCapabilities::text_only();
    let primary = rustx::model::ModelInvocationView {
        model: rustx_declarations::model::catalog::ModelRef::parse(reference)
            .expect("a valid model reference"),
        protocol: rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions,
        context_window: 128_000,
        model_max_output_tokens: 4096,
        max_output_tokens: 4096,
        profile: None,
        request_params: rustx_declarations::model::request_params::RequestParams::new(),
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

pub fn attempt_model_with_window(
    adapter: std::sync::Arc<dyn rustx_host::adapter::ModelAdapter>,
    model: &str,
    context_window: u64,
    max_output_tokens: u32,
) -> rustx::model::AttemptModelSnapshot {
    use model::{FixtureModel, ScriptedAdapterFactory, fixture_session_model};
    let reference = format!("fixture/{model}");
    fixture_session_model(
        &[FixtureModel::text(
            &reference,
            rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions,
        )
        .with_context_window(context_window)
        .with_max_output_tokens(max_output_tokens)],
        &reference,
        &ScriptedAdapterFactory::new(adapter),
    )
    .snapshot()
    .unwrap()
}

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

#[test]
#[should_panic(
    expected = "RUSTX_REQUIRE_PROVIDER_EMULATOR is set but uv is not on PATH; fixture boundary cannot run"
)]
fn uv_prerequisite_fails_closed_when_required() {
    let directory = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([directory.path()]).unwrap();
    super::common::provider_emulator::uv_prerequisite(Some(&path), true, "fixture boundary");
}
