use super::super::support;

use std::sync::Arc;

use rustx::capabilities::{CapabilityCoordinator, CapabilityCoordinatorConfig};
use rustx_model::event::ModelEvent;
use rustx_transcript::model::finish::ModelFinishReason;
use {
    rustx::context::AgentStatusEngine,
    rustx_host::tokens::{DefaultTokenEstimator, TokenEstimator},
};

use rustx::runtime::driver::{ConversationContextConfig, SessionConfig, SessionDriver};
use rustx::runtime::identity::AgentId;
use rustx::session_view::{ViewHost, ViewHostConfig};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::runtime::ConversationToolRuntime;

use support::fake::{FakeModel, FakeStep};

struct Bundle {
    _dir: tempfile::TempDir,
    runtime: ConversationToolRuntime,
    coordinator: CapabilityCoordinator,
}

async fn new_bundle(conversation: &str) -> Bundle {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let runtime = ConversationToolRuntime::from_config(
        rustx::runtime::identity::ConversationId::new(conversation),
        rustx::tools::runtime::ToolRuntimeConfig::new(&workspace, dir.path().join("artifacts"))
            .with_extensions(rustx::extensions::NativeAgentExtensions::with_agent_status(
                rustx::context::AgentStatusConfig::default(),
            )),
    )
    .expect("tool runtime");
    let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
        source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
        conversation_id: runtime.conversation_id().clone(),
        workspace: runtime.workspace().clone(),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        extension_tools: runtime.extension_tool_plane(),
        agent_activation: rustx::capabilities::AgentActivation::default(),
        skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
        mcp_servers: std::collections::BTreeMap::new(),
        base_environment: runtime.environment().clone(),
        environment_store_root: dir.path().join("skill-env"),
    })
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    Bundle {
        _dir: dir,
        runtime,
        coordinator,
    }
}

fn try_config(
    runtime: ConversationToolRuntime,
    coordinator: CapabilityCoordinator,
    model: Arc<FakeModel>,
) -> Result<(SessionDriver, ViewHostConfig), rustx::runtime::SessionDriverError> {
    let estimator: Arc<dyn TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let driver = SessionDriver::new(SessionConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-a"),
        model: support::model::scripted_session_model(model),
        approval_mode:
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(rustx::context::SystemClock),
            estimator,
            status_engine: Some(AgentStatusEngine::default()),
        },
        tool_runtime: runtime,
        resources: Arc::new(rustx::runtime::RuntimeResourceSnapshot::new(
            rustx::runtime::RuntimeResourceRevision::new(1),
            Vec::new(),
            None,
            rustx::context::ContextAssembly::new(),
            coordinator.current_snapshot(),
        )),
        capability: coordinator,
        clock: None,
        initial_messages: Vec::new(),
        subagents: None,
        role: crate::runtime::ConversationRole::Root,
    })?;
    Ok((driver.clone(), ViewHostConfig { runtime: driver }))
}

fn config(
    runtime: ConversationToolRuntime,
    coordinator: CapabilityCoordinator,
    model: Arc<FakeModel>,
) -> (SessionDriver, ViewHostConfig) {
    try_config(runtime, coordinator, model).expect("conversation runtime")
}

fn one_turn_stop() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            text: "done".to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn text(text: &str) -> Vec<rustx_transcript::message::types::UserContentBlock> {
    vec![rustx_transcript::message::types::UserContentBlock::Text(
        rustx_transcript::message::content::TextBlock {
            text: text.to_owned(),
        },
    )]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawn_prompt_displaces_the_inflight_gate() {
    use crate::runtime::hooks::lifecycle::LifecycleHooks;
    use rustx_session::hooks::{HookInputAction, HookSubmissionStatus};
    use std::time::Duration;

    let mut bundle = new_bundle("conv_978c7a00-2dc9-77bb-883d-e0ffc411cb3c").await;
    let workspace = bundle.runtime.workspace().root().to_owned();
    let client = crate::session_execution_support::ExecutionFixture::new(&workspace);
    let layer = crate::local_runtime::authoring::RuntimeLayer {
    hooks: Some(serde_json::from_value(serde_json::json!([{
        "id":"prompt", "phase":"user_prompt_submit", "deadline_seconds":10,
        "handler":{"type":"command", "argv":["/bin/sh", "-c", "cat >/dev/null && touch checking-prompt && exec sleep 30"]}
    }])).unwrap()),
        ..Default::default()
    };
    bundle.runtime.hooks = Some(Arc::new(LifecycleHooks::new(
        Arc::new(layer.resolve().unwrap()),
        crate::credentials::CredentialSnapshot::default(),
        Some(client.scope.clone()),
        workspace.clone(),
    )));
    let (runtime, _host_config) = config(
        bundle.runtime,
        bundle.coordinator,
        Arc::new(FakeModel::new(Vec::new())),
    );
    runtime.activate();
    let key = "app-server:withdraw";
    let worker = runtime.clone();
    let waiter = tokio::spawn(async move {
        worker
            .vet_human(key, &text("withdraw me"), HookInputAction::Queue)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !workspace.join("checking-prompt").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let store = runtime.store();
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = store.hook_submission_status(key).unwrap().unwrap();
            if status != HookSubmissionStatus::Checking {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let rows = store.read_hook_runs(key).unwrap();
    assert_eq!(status, HookSubmissionStatus::Unconsumed);
    assert_eq!(
        rows[0].disposition,
        Some(rustx_transcript::hooks::HookDisposition::DisplacedByCancellation)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cloning_a_tool_runtime_does_not_create_a_new_binding_identity() {
    let bundle = new_bundle("conv_978c7a00-2dc9-77bb-883d-e0ffc411cb3c").await;
    let clone = bundle.runtime.clone();
    let second_clone = clone.clone();
    assert!(!bundle.runtime.is_session_view_bound());
    assert!(!bundle.runtime.is_driver_bound());
    assert!(!clone.is_driver_bound());

    let (runtime, host_config) = config(
        bundle.runtime.clone(),
        bundle.coordinator.clone(),
        Arc::new(FakeModel::new(Vec::new())),
    );
    let _host = ViewHost::new(host_config).expect("the first host binds the runtime identity");
    runtime.activate();

    assert!(bundle.runtime.is_driver_bound());
    assert!(clone.is_driver_bound());
    assert!(second_clone.is_driver_bound());
    assert!(bundle.coordinator.is_driver_bound());
    assert!(bundle.runtime.is_session_view_bound());
    assert!(clone.is_session_view_bound());
    assert!(bundle.coordinator.is_session_view_bound());
    assert_eq!(
        runtime.conversation_id().as_str(),
        "conv_978c7a00-2dc9-77bb-883d-e0ffc411cb3c"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_the_host_never_rebinds_the_runtime_identity() {
    let bundle = new_bundle("conv_a84801f6-efc4-7057-a622-44f40e7c36b0").await;
    let (runtime, host_config) = config(
        bundle.runtime.clone(),
        bundle.coordinator.clone(),
        Arc::new(FakeModel::new(Vec::new())),
    );
    let host = ViewHost::new(host_config).expect("first host");
    runtime.activate();
    drop(host);
    assert!(
        bundle.runtime.is_session_view_bound(),
        "the client binding outlives the host it bound"
    );
    assert!(
        bundle.runtime.is_driver_bound(),
        "the coordinator binding outlives the runtime it bound"
    );

    let rebind = try_config(
        bundle.runtime.clone(),
        bundle.coordinator.clone(),
        Arc::new(FakeModel::new(Vec::new())),
    );
    assert!(
        matches!(
            rebind,
            Err(rustx::runtime::SessionDriverError::RuntimeAlreadyBound {
                conversation_id,
            }) if conversation_id.as_str() == "conv_a84801f6-efc4-7057-a622-44f40e7c36b0"
        ),
        "a surviving runtime bundle is never rebound: recovery policy is not a host-binding concern"
    );

    let fresh = new_bundle("conv_a84801f6-efc4-7057-a622-44f40e7c36b0").await;
    assert!(!fresh.runtime.is_session_view_bound());
    let (fresh_runtime, fresh_host_config) = config(
        fresh.runtime.clone(),
        fresh.coordinator.clone(),
        Arc::new(FakeModel::new(Vec::new())),
    );
    let host = ViewHost::new(fresh_host_config).expect("a fresh runtime identity is bindable");
    fresh_runtime.activate();
    host.checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("the fresh host is operational");
    assert!(fresh.runtime.is_session_view_bound());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_replaces_the_attachment_not_the_host() {
    let bundle = new_bundle("conv_090b02e3-c92a-7a0d-a2ef-7550fd8604bb").await;
    let (runtime, host_config) = config(
        bundle.runtime.clone(),
        bundle.coordinator.clone(),
        Arc::new(FakeModel::new(Vec::new())),
    );
    let host = ViewHost::new(host_config).expect("host");
    runtime.activate();

    let first = host.attach().unwrap();
    let first_id = first.attachment_id().clone();
    drop(first);
    assert!(
        bundle.runtime.is_session_view_bound(),
        "detach never releases the runtime binding"
    );

    let second = host.attach().unwrap();
    let second_id = second.attachment_id().clone();
    assert_ne!(
        first_id, second_id,
        "reconnect receives a fresh attachment identity"
    );
    host.checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("the host served both attachments");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_host_conversation_identity_is_the_tool_runtime_identity() {
    let bundle = new_bundle("conv_8be1e7cd-b2fb-777b-9ef7-7c224acce42c").await;
    let model = Arc::new(FakeModel::new(vec![one_turn_stop()]));
    let (runtime, host_config) = config(
        bundle.runtime.clone(),
        bundle.coordinator.clone(),
        model.clone(),
    );
    let host = ViewHost::new(host_config).expect("host");
    runtime.activate();
    let authority = bundle.runtime.conversation_id().clone();

    assert_eq!(host.conversation_id(), &authority);

    let attachment = host.attach().expect("attach");
    let subscription = attachment
        .subscribe_view(rustx::session_view::ViewCursor::new(0))
        .expect("subscribe");
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(
        snapshot.conversation_id(),
        &authority,
        "the projection read model carries the tool runtime's conversation"
    );

    let response = attachment.submit_inbound(text("go")).await;
    let rustx::runtime::driver::InboundAdmission { message_id, .. } =
        response.expect("inbound accepted");
    assert_eq!(
        message_id.as_str(),
        format!("{authority}-inbound-1"),
        "generated inbound message ids are scoped to the one conversation"
    );

    let settled_attempt = loop {
        let delivery = tokio::time::timeout(std::time::Duration::from_mins(2), subscription.next())
            .await
            .expect("the stream must not stall");
        let (
            rustx::session_view::ViewDelivery::View { view: event, .. }
            | rustx::session_view::ViewDelivery::Delta { view: event, .. }
        ) = delivery
        else {
            panic!("subscription stays open, got {delivery:?}");
        };
        if let Some(attempt) = &event.snapshot.attempt
            && matches!(
                attempt.phase,
                rustx::session_view::ViewAttemptPhase::Settled { .. }
            )
        {
            break attempt.attempt_id.clone().unwrap();
        }
    };
    assert_eq!(
        settled_attempt.as_str(),
        format!("{authority}-attempt-0"),
        "generated attempt ids are scoped to the one conversation"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "the attempt actually ran against the model"
    );
    let (settled, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let attempt = settled.attempt.expect("the attempt is projected");
    assert_eq!(attempt.attempt_id.as_ref(), Some(&settled_attempt));
}
