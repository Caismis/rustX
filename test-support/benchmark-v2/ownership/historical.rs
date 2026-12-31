struct ScheduledFixture {
    _dir: tempfile::TempDir,
    runtime: ConversationRuntime,
    store: Arc<dyn crate::durable::ConversationStore>,
    _binding: crate::scheduler::ScheduleBinding,
    contract: crate::runtime::workflow::scheduled::PinnedScheduledWorkflow,
    start: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowHead,
}

async fn scheduled_fixture() -> ScheduledFixture {
    use crate::runtime::identity::{SessionId, SessionNodeId};
    use crate::runtime::workflow::scheduled::{
        ScheduledWorkflowPreparation, lifecycle::ScheduledWorkflowState,
    };
    use crate::runtime::workflow::{WorkflowCatalog, WorkflowProgram};
    use crate::scheduler::*;
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().expect("temp dir");
    let workflow_id = crate::runtime::workflow::WorkflowId::parse("scheduled").unwrap();
    let program = WorkflowProgram::compile(
        workflow_id.clone(),
        serde_json::from_value({
            serde_json::json!({
                "description":"Native scheduled run","timeout_ms":1000,
                "block":{"input":{"type":"object","properties":{"answer":{"type":"string","default":"native durable return"}},"additionalProperties":false},
                "nodes":{"workflow_start":{"type":"start"},"done":{"type":"return","outputs":[{"variable":"answer","value_selector":["args","answer"]}]}},
                "edges":[{"from":"workflow_start","to":"done"}]}
            })
        })
        .unwrap(),
    )
    .unwrap();
    let mut workflows = WorkflowCatalog::new([program]).unwrap();
    let available_tools = crate::capabilities::AvailableToolCatalog::default();
    workflows.admit(
        &available_tools,
        &crate::capabilities::CapabilityAvailability::new(),
        &crate::skills::SkillSnapshot::new(Vec::new()),
        &crate::runtime::subagent::AgentCatalog::empty(),
        &BTreeMap::new(),
    );
    let (runtime, _) = test_support::headless_runtime_with_options(
        &dir,
        vec![],
        None,
        None,
        test_support::HeadlessRuntimeOptions {
            workflow_catalog: workflows,
            ..test_support::HeadlessRuntimeOptions::default()
        },
    )
    .await;
    {
        let mut state = runtime.inner.lock_state();
        let mut config = crate::local_runtime::config::CurrentRuntimeConfig::from_toml_slice(
            b"agent_id='agent-a'\n[agent]\nworkflows=['scheduled']\n[agent.model]\nmodel='scripted/scripted'\n",
        )
        .unwrap();
        config.approval_mode = ApprovalMode::FullAccess;
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let resources = state.config.resources.as_ref();
        let capability = resources.capability().as_ref();
        let profile = resolve_agent_profile(
            &config.agent.lower().unwrap(),
            &AgentProfileAuthority {
                tools: capability.available_tools(),
                availability: resources.capability_availability(),
                skills: capability.skills(),
                workflows: &resources.workflows().enabled_ids(),
                scope: AgentScope::Root,
            },
        );
        let capability = capability
            .clone()
            .with_resolved_profile(Some(Arc::new(profile)));
        let configuration = crate::runtime::resources::RuntimeConfiguration {
            config: Arc::new(config),
            models: state.config.model.registry().unwrap().clone(),
            resource_definitions: Vec::new(),
            resource_diagnostics: Vec::new(),
            authored: crate::local_runtime::configuration::generation::AuthoredConfiguration {
                component_revisions: BTreeMap::new(),
                source_revisions: BTreeMap::new(),
                effective:
                    crate::local_runtime::configuration::settings::SourceDocumentView::default(),
                provenance: BTreeMap::new(),
            },
        };
        state.config.resources = Arc::new(
            resources
                .clone()
                .with_admitted_capability(
                    Arc::new(capability),
                    resources.capability_availability().clone(),
                )
                .with_configuration(configuration),
        );
    }
    runtime.activate();
    let store = runtime.store();
    let binding = ScheduleBinding {
        session_id: SessionId::new("ses_01900000-0000-7000-8000-000000000001"),
        node_id: SessionNodeId::new("node_01900000-0000-7000-8000-000000000001"),
        conversation_id: runtime.conversation_id().clone(),
    };
    let (catalog_changed, _watch) = tokio::sync::watch::channel(());
    runtime
        .inner
        .tool_runtime
        .schedule()
        .bind(
            binding.clone(),
            Default::default(),
            Arc::new(tokio::sync::Notify::new()),
            catalog_changed,
        )
        .expect("bind schedule control");
    let (resources, model_config, approval) = {
        let state = runtime.inner.lock_state();
        (
            state.config.resources.clone(),
            state.config.model.config().clone(),
            state.config.effective_approval_mode,
        )
    };
    let contract = ScheduledWorkflowPreparation::new(binding.clone(), resources, model_config)
        .expect("scheduled preparation")
        .with_approval_mode(approval)
        .prepare(&workflow_id, &serde_json::json!({}))
        .expect("prepare scheduled workflow")
        .contract()
        .clone();
    struct Clock(chrono::DateTime<chrono::Utc>);
    impl crate::runtime::types::RuntimeClock for Clock {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            self.0
        }
    }
    let now = chrono::Utc::now();
    let command = ScheduleCommand {
        command_id: "live".into(),
        mutation: ScheduleMutation::CreateWorkflow {
            title: "Live claim".into(),
            workflow_id,
            arguments: serde_json::json!({}),
            timing: ScheduleTiming::After { seconds: 1 },
        },
    };
    let ScheduleCommandResult::Applied { receipt } = store
        .schedule_workflow_command(
            &binding,
            &command,
            &Clock(now),
            &ScheduleCommandAuthority::RuntimeControl,
            &contract,
        )
        .unwrap()
    else {
        panic!("schedule refused")
    };
    let schedule = store.schedule_get(&receipt.id).unwrap().unwrap();
    let ScheduleAdmission::WorkflowAdmitted { start, .. } = store
        .admit_scheduled_target(
            &schedule.id,
            schedule.revision,
            &Clock(now + chrono::Duration::seconds(1)),
        )
        .unwrap()
    else {
        panic!("admission refused")
    };
    assert!(matches!(
        start.state,
        ScheduledWorkflowState::Accepted { .. }
    ));
    ScheduledFixture {
        _dir: dir,
        runtime,
        store,
        _binding: binding,
        contract,
        start: *start,
    }
}
