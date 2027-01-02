use std::sync::Arc;

use rustx::runtime::identity::{AgentId, ConversationId, ToolCallId};
use rustx::runtime::subagent::{SubagentRegistry, SubagentRegistryConfig, SubagentSpawnPlan};
use rustx_transcript::runtime::types::SystemClock;
use rustx_transcript::tools::types::{
    ToolExecutionStatus, ToolInvocation, ToolInvocationMode, ToolResultContent,
};

pub(crate) struct SubagentPlane {
    pub(crate) registry: SubagentRegistry,
    pub(crate) store: Arc<rustx_session::Session>,
    pub(crate) conversation_id: ConversationId,
    pub(crate) runtime_root: std::path::PathBuf,
    #[allow(clippy::used_underscore_binding)]
    _dir: tempfile::TempDir,
}

pub(crate) fn subagent_plane() -> SubagentPlane {
    subagent_plane_for("conv_35227a88-2fb4-735f-ad8e-ec0b35ff2a42")
}

pub(crate) fn subagent_plane_for(conversation: &str) -> SubagentPlane {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace = dir.path().join("workspace");
    let runtime_root = dir.path().join("runtime");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::create_dir_all(&runtime_root).expect("runtime root");
    let conversation_id = ConversationId::new(conversation);
    let store = Arc::new(
        rustx_session::Session::in_memory(conversation_id.clone()).expect("in-memory store"),
    );
    let mailbox = rustx::runtime::inbound::ConversationInboundMailbox::for_session(store.clone());
    let registry = SubagentRegistry::new(SubagentRegistryConfig {
        conversation_id: conversation_id.clone(),
        agent_id: AgentId::new("agent-parent-162"),
        mailbox,
        clock: Arc::new(SystemClock),
        monotonic_clock: Arc::new(
            rustx_transcript::runtime::monotonic::ManualMonotonicClock::new(),
        ),
        spawn: SubagentSpawnPlan {
            session_id: crate::runtime::identity::SessionId::new(
                "ses_01900000-0000-7000-8000-000000000001",
            ),

            program: std::path::PathBuf::from("/nonexistent/rustx"),
            product_root: crate::runtime::local_storage::ProductRoot::create(&runtime_root.clone())
                .expect("product root"),
        },
        workspace: workspace.clone(),
        max_active: 4,
    });
    SubagentPlane {
        registry,
        store,
        conversation_id,
        runtime_root,
        _dir: dir,
    }
}

pub(crate) fn background_invocation(tool: &str) -> ToolInvocation {
    ToolInvocation {
        id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("call-162-bg"),
        },
        tool_id: rustx::runtime::identity::ToolId::new(format!("tool-{tool}")),
        tool_name: tool.to_owned(),
        mode: ToolInvocationMode::Background,
        arguments: serde_json::json!({}),
    }
}

pub(crate) fn json_content(
    result: &rustx_transcript::tools::types::ToolExecutionResult,
) -> serde_json::Value {
    assert_eq!(result.status, ToolExecutionStatus::Success);
    match &result.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    }
}

pub(crate) fn failure_message(
    result: &rustx_transcript::tools::types::ToolExecutionResult,
) -> String {
    match &result.status {
        ToolExecutionStatus::Failed { error } => error.clone(),
        other => panic!("expected failure, got {other:?}"),
    }
}

pub(crate) fn adopt_job_followup(
    runtime: &rustx::tools::runtime::ConversationToolRuntime,
) -> (
    rustx_session::working_set::WorkingSet,
    rustx::agent::InitialTurnTrigger,
) {
    use rustx::runtime::inbound::FreshInboundTurn;
    let mailbox = runtime.mailbox();
    let batch = mailbox
        .select_idle_batch()
        .unwrap()
        .expect("queued Job followup");
    assert_eq!(batch.items.len(), 1);
    let message = &batch.items[0].message;
    assert_eq!(
        message.kind,
        rustx_transcript::message::types::InboundKind::QueuedMessage
    );
    let turn = FreshInboundTurn::new(vec![message.id.clone()]).unwrap();
    let adopted = mailbox.adopt_pending_batch(&batch, None).unwrap();
    assert_eq!(adopted.items.len(), 1);
    let history = runtime.durable_store().load_canonical().unwrap();
    (
        rustx_session::working_set::WorkingSet::from_messages(history).unwrap(),
        rustx::agent::InitialTurnTrigger::FreshInbound(turn),
    )
}
