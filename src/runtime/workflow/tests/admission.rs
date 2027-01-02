use super::*;

fn cfg274_agent_source() -> WorkflowProgram {
    workflow_agent_with(json!({}))
}

fn workflow_agent_with(overrides: serde_json::Value) -> WorkflowProgram {
    let mut agent = json!({"type":"agent","profile":"reviewer","task":[{"type":"literal","value":"Review"}],"output":{"type":"json_schema","schema":schema(json!({}), &[])}});
    let serde_json::Value::Object(overrides) = overrides else {
        panic!("expected Agent overrides to be an object");
    };
    agent.as_object_mut().unwrap().extend(overrides);
    WorkflowProgram::compile(WorkflowId::parse("review").unwrap(), serde_json::from_value(json!({
        "description":"Static review", "block": {
            "input":schema(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},"agent":agent,"done":{"type":"return","outputs":[]}},"edges": [{"from":"workflow_start","to":"agent"},{"from":"agent","to":"done"}],}
    })).unwrap()).unwrap()
}

fn cfg274_agents(document: &str) -> crate::runtime::subagent::AgentCatalog {
    let document = crate::local_runtime::agent_resources::parse(document).unwrap();
    let mut role = document.lower().unwrap();
    if document.capabilities.as_ref().is_some_and(|list| {
        list.contains(&crate::local_runtime::config::RoleCapability::Extensions)
    }) {
        use rustx_declarations::capabilities::selection::{
            SourcePolicyDocument, SourceToolSelection,
        };
        role.tools.sources.insert(
            rustx_declarations::capabilities::source::ToolSourceId::Mcp(
                crate::runtime::identity::McpServerId::new("github"),
            ),
            SourcePolicyDocument::direct(SourceToolSelection::All),
        );
    }
    crate::runtime::subagent::AgentCatalog::new([NamedAgentDefinition::new(
        profile("reviewer"),
        role,
        "reviewer.md".into(),
    )
    .unwrap()])
    .unwrap()
}

fn cfg274_admit_child(
    source: WorkflowProgram,
    agents: &crate::runtime::subagent::AgentCatalog,
    available: &crate::capabilities::AvailableToolCatalog,
    availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
    skills: &SkillSnapshot,
) -> WorkflowCatalog {
    let mut catalog = WorkflowCatalog::new([source]).unwrap();
    let servers = [(
        crate::runtime::identity::McpServerId::new("github"),
        crate::tools::mcp::McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: crate::tools::mcp::McpTransportConfig::Stdio {
                program: "never-started".into(),
                args: Vec::new(),
                cwd: None,
                environment: BTreeMap::new(),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
    )]
    .into();
    catalog.admit(available, availability, skills, agents, &servers);
    catalog
}

fn cfg274_reasons(catalog: &WorkflowCatalog) -> &[WorkflowAdmissionDiagnostic] {
    let WorkflowAdmission::Disabled(reasons) =
        &catalog.entries().values().next().unwrap().admission
    else {
        panic!("expected atomic disable");
    };
    assert!(catalog.enabled_exposures().is_empty());
    reasons
}

#[test]
fn release_check_reports_both_blockers_before_dispatch() {
    let id = WorkflowId::parse("release_check").unwrap();
    let source = WorkflowProgram::compile(
        id.clone(),
        serde_yaml_ng::from_str(include_str!(
            "../../../../tests/process/app_server/code_mode_permissions/release_check.yaml"
        ))
        .unwrap(),
    )
    .unwrap();
    let admit = |agents: &crate::runtime::subagent::AgentCatalog| {
        let catalog = cfg274_admit_child(
            source.clone(),
            agents,
            &crate::capabilities::AvailableToolCatalog::default(),
            &rustx_declarations::capabilities::availability::CapabilityAvailability::default(),
            &SkillSnapshot::default(),
        );
        assert!(catalog.executable(&id).is_err());
        assert!(catalog.entries()[&id].request().is_none());
        cfg274_reasons(&catalog)
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        admit(&crate::runtime::subagent::AgentCatalog::empty()),
        ["block.nodes.changes.selector", "block.nodes.review.profile"]
    );
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: [read]\n---\nReview");
    assert_eq!(admit(&agents), ["block.nodes.changes.selector"]);
}

#[test]
fn release_check_rejects_incompatible_fixed_contracts_before_any_call() {
    use {
        crate::capabilities::AvailableToolCatalog,
        rustx_declarations::capabilities::availability::CapabilitySourceState,
        rustx_declarations::capabilities::source::ToolSourceId,
    };
    let git = crate::runtime::identity::McpServerId::new("git");
    let mut method = definition();
    method.name = "get_pull_request".into();
    method.origin = ToolOrigin::Mcp {
        server_id: git.clone(),
        source: None,
        annotations: None,
        plugin: None,
    };
    method.input_schema = schema(json!({"pr":{"type":"string"}}), &["pr"]).into();
    let output = schema(json!({"patch":{"type":"string"}}), &["patch"]);
    method.output_schema =
        Some(json!({"type":"object","properties":{"structuredContent":output}}).into());
    let mut response = terminal(ToolExecutionStatus::Success);
    response.content = vec![ToolResultContent::Json {
        value: json!({"patch":false}),
    }];
    assert!(tool::validate_provider_output(&method, &response).is_err());
    response.content = vec![ToolResultContent::Json {
        value: json!({"patch":"diff"}),
    }];
    tool::validate_provider_output(&method, &response).unwrap();
    let probe = Probe::new(ToolExecutionStatus::Success);
    let available = AvailableToolCatalog::new(
        ToolRegistry::from_registrations([ToolRegistration::plain(method, probe.clone())])
            .unwrap()
            .validated_registrations(),
    );
    let mut document: serde_json::Value = serde_yaml_ng::from_str(include_str!(
        "../../../../tests/process/app_server/code_mode_permissions/release_check.yaml"
    ))
    .unwrap();
    let block = &mut document["block"];
    block["nodes"]["repeat"] = block["nodes"]["changes"].clone();
    block["nodes"]["repeat"]["arguments"] = json!({"type":"reference","path":["changes"]});
    block["nodes"]["repeat"]["result"] =
        json!({"type":"json","schema":schema(json!({"text":{"type":"string"}}), &["text"])});
    block["edges"][1]["to"] = json!("repeat");
    block["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"from":"repeat","to":"plan"}));
    let source = WorkflowProgram::compile(
        WorkflowId::parse("release_check").unwrap(),
        serde_json::from_value(document).unwrap(),
    )
    .unwrap();
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: [read]\n---\nReview");
    let catalog = cfg274_admit_child(
        source,
        &agents,
        &available,
        &[(ToolSourceId::Mcp(git), CapabilitySourceState::Ready)].into(),
        &SkillSnapshot::default(),
    );
    let paths = cfg274_reasons(&catalog)
        .iter()
        .map(|diagnostic| diagnostic.path.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        paths,
        BTreeSet::from([
            "block.nodes.repeat.arguments",
            "block.nodes.repeat.result.schema"
        ])
    );
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
}

#[test]
fn missing_roles_block_admission_but_offline_optional_extensions_do_not() {
    let skills = SkillSnapshot::default();
    let available = crate::capabilities::AvailableToolCatalog::default();
    let availability =
        rustx_declarations::capabilities::availability::CapabilityAvailability::new();
    let absent = cfg274_admit_child(
        cfg274_agent_source(),
        &crate::runtime::subagent::AgentCatalog::empty(),
        &available,
        &availability,
        &skills,
    );
    assert!(matches!(
        cfg274_reasons(&absent)[0].reason,
        WorkflowDependencyFailure::Agent(
            crate::runtime::agent_profile::AgentProfileDiagnostic::AgentUnavailable { .. }
        )
    ));
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: [extensions]\n---\nReview");
    let offline = cfg274_admit_child(
        cfg274_agent_source(),
        &agents,
        &available,
        &availability,
        &skills,
    );
    assert!(
        offline
            .executable(&WorkflowId::parse("review").unwrap())
            .is_ok()
    );
}

#[test]
fn agent_profiles_preserve_omission_and_reject_old_overrides() {
    let mut document = json!({"type":"agent","task":[{"type":"literal","value":"Review"}],"output":{"type":"text"}});
    let node: WorkflowNodeDefinition = serde_json::from_value(document.clone()).unwrap();
    assert!(serde_json::to_value(node).unwrap().get("profile").is_none());
    for field in ["tools", "skills", "context", "agent", "profile"] {
        document[field] = serde_json::Value::Null;
        assert!(
            serde_json::from_value::<WorkflowNodeDefinition>(document.clone()).is_err(),
            "{field}"
        );
        document.as_object_mut().unwrap().remove(field);
    }
}

#[test]
fn cfg274_all_freezes_exact_source_set_and_recovery_readmits_only_new_catalog() {
    let plane = workflow_test_plane(1);
    let context = workflow_test_context(&plane);
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: [extensions]\n---\nReview");
    let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(
        crate::runtime::identity::McpServerId::new("github"),
    );
    let ready = [(
        source,
        rustx_declarations::capabilities::availability::CapabilitySourceState::Ready,
    )]
    .into();
    let available = |names: &[&str]| {
        crate::capabilities::AvailableToolCatalog::metadata(names.iter().map(|name| {
            let mut tool = definition();
            tool.name = (*name).into();
            tool.id = crate::runtime::identity::ToolId::new(format!("github-{name}"));
            tool.origin = ToolOrigin::Mcp {
                server_id: crate::runtime::identity::McpServerId::new("github"),
                source: None,
                annotations: None,
                plugin: None,
            };
            tool
        }))
    };
    let program = cfg274_agent_source;
    let skills = SkillSnapshot::default();
    let r1 = cfg274_admit_child(program(), &agents, &available(&["a", "b"]), &ready, &skills);
    let r2 = cfg274_admit_child(program(), &agents, &available(&["c"]), &ready, &skills);
    let frozen = |catalog: &WorkflowCatalog| {
        context
            .agent
            .bind_workflow_agent(
                catalog
                    .executable(&WorkflowId::parse("review").unwrap())
                    .unwrap()
                    .agent_nodes()[0]
                    .resolved
                    .as_ref()
                    .unwrap(),
            )
            .unwrap()
    };
    assert_eq!(
        frozen(&r1)
            .tools
            .iter()
            .map(crate::runtime::subagent::resolver::ResolvedSubagentTool::name)
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(
        frozen(&r2)
            .tools
            .iter()
            .map(crate::runtime::subagent::resolver::ResolvedSubagentTool::name)
            .collect::<Vec<_>>(),
        ["c"]
    );
    let lost = cfg274_admit_child(
        program(),
        &agents,
        &available(&[]),
        &rustx_declarations::capabilities::availability::CapabilityAvailability::new(),
        &skills,
    );
    assert_eq!(frozen(&lost).tools.len(), 0);
    assert_eq!(frozen(&r1).tools.len(), 2);
    let recovered = cfg274_admit_child(
        program(),
        &agents,
        &available(&["recovered"]),
        &ready,
        &skills,
    );
    assert_eq!(frozen(&recovered).tools[0].name(), "recovered");
}

#[tokio::test]
async fn invalid_fixed_arguments_in_an_inactive_branch_block_the_first_call() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let mut source = program_definition();
    let block = &mut source.block;
    let mut late = block.nodes["check"].clone();
    let WorkflowNodeDefinition::Tool { arguments, .. } = &mut late else {
        unreachable!()
    };
    *arguments = WorkflowValue::Literal {
        value: json!({"passed":false}),
    };
    block.nodes.insert("late".into(), late);
    block
        .edges
        .iter_mut()
        .find(|edge| edge.to == "no")
        .unwrap()
        .to = "late".into();
    block.edges.push(WorkflowEdgeDefinition {
        from: "late".into(),
        to: "no".into(),
        port: None,
    });
    let source = Arc::new(compile_test(source).unwrap());
    let context =
        context(&plane, probe.clone(), full_access_lifecycle()).with_test_workflow(&source);
    let (_, cancellation) = workflow_cancellation();
    let Err(WorkflowRunError::Disabled { diagnostics, .. }) = runtime
        .run_foreground(
            source.id().clone(),
            ToolCallId::new("no-effects"),
            context.clone(),
            json!({"passed":true}),
            cancellation,
        )
        .await
    else {
        panic!("invalid inactive branch must prevent admission")
    };
    assert_eq!(diagnostics[0].path, "block.nodes.late.arguments");
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.read_model.snapshot().runs, Vec::new());

    let mut premature = (*source).clone();
    let WorkflowNodeProgram::Tool { selector, .. } = &premature.block.nodes["check"] else {
        unreachable!()
    };
    premature
        .frozen_tools
        .insert(selector.clone(), definition());
    let id = WorkflowRunId {
        conversation_id: runtime.event_store.conversation_id().clone(),
        origin: context.agent.attempt_id().unwrap().clone().into(),
        invocation: 1,
    };
    let (_, cancellation) = workflow_cancellation();
    let mut context = context;
    let cancellation = context.start_timer(&cancellation, premature.timeout());
    runtime
        .run_native(
            Arc::new(premature),
            id,
            Some(ToolCallId::new("early")),
            context,
            json!({"passed":true}),
            cancellation,
            None,
        )
        .await
        .unwrap();
    assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cfg274_disabled_direct_start_runs_zero_nodes_tools_and_children() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(
        &plane,
        probe.clone(),
        crate::agent::AttemptLifecycle::full_access(),
    );
    let mut source = program_definition();
    let WorkflowNodeDefinition::Tool { selector, .. } =
        source.block.nodes.get_mut("check").unwrap()
    else {
        panic!()
    };
    *selector = rustx_declarations::capabilities::selection::ExactToolSelector::Builtin {
        name: "missing".into(),
    }
    .into();
    source.block.nodes.insert("first_child".into(), serde_json::from_value(json!({"type":"agent","profile":"reviewer","task":[{"type":"literal","value":"Review"}],"output":{"type":"json_schema","schema":schema(json!({}), &[])}})).unwrap());
    source.block.edges.push(WorkflowEdgeDefinition {
        from: "first_child".into(),
        to: "check".into(),
        port: None,
    });
    source
        .block
        .edges
        .retain(|edge| edge.from != "workflow_start");
    source.block.edges.insert(
        0,
        crate::runtime::workflow::WorkflowEdgeDefinition {
            from: "workflow_start".into(),
            to: "first_child".into(),
            port: None,
        },
    );
    let source = Arc::new(compile_test(source).unwrap());
    let context = context.with_test_workflow(&source);
    let before = plane.registry.listing(false, 100);
    let expected =
        serde_json::to_value(cfg274_reasons(context.agent.resources().workflows())).unwrap();
    for call in ["first", "second"] {
        let (_, cancellation) = workflow_cancellation();
        let error = runtime
            .run_foreground(
                source.id().clone(),
                ToolCallId::new(call),
                context.clone(),
                json!({"passed":true}),
                cancellation,
            )
            .await
            .unwrap_err();
        let WorkflowRunError::Disabled { diagnostics, .. } = error else {
            panic!("must retain admission reason")
        };
        assert_eq!(serde_json::to_value(diagnostics).unwrap(), expected);
    }
    let expected_status = context
        .agent
        .resources()
        .workflows()
        .executable(source.id())
        .unwrap_err()
        .execution_status();
    let mut registrations = ToolRegistry::new();
    crate::tools::native::register_workflow_tools(
        &mut registrations,
        &runtime,
        context.agent.resources().workflows(),
    )
    .unwrap();
    assert!(
        registrations.names().is_empty(),
        "disabled sources contribute no executable registrations"
    );
    let (_, cancellation) = workflow_cancellation();
    let (native_result, _) = run_outer(runtime.clone(), source, context, cancellation).await;
    assert_eq!(
        native_result.status, expected_status,
        "native and direct starts retain the same disabled reason"
    );
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
    assert_eq!(
        format!("{:?}", plane.registry.listing(false, 100)),
        format!("{before:?}")
    );
    assert_eq!(runtime.read_model.snapshot().runs, Vec::new());
    assert!(
        !plane
            .store
            .read_events(None, 128)
            .unwrap()
            .events
            .iter()
            .any(|event| matches!(
                event.event,
                RuntimeEvent::WorkflowStarted { .. } | RuntimeEvent::WorkflowNodeSettled { .. }
            ))
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn named_children_do_not_inherit_automatic_skill_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).unwrap();
    for (root, name, description, extra) in [
        (home.join(".agents/skills"), "review", "global", ""),
        (
            workspace_root.join(".agents/skills"),
            "review",
            "workspace",
            "",
        ),
        (
            home.join(".agents/skills"),
            "root-only-visible",
            "visible",
            "",
        ),
        (
            workspace_root.join(".agents/skills"),
            "excluded",
            "excluded",
            "\ndisable-model-invocation: true",
        ),
    ] {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {description}{extra}\n---\nSECRET_LAZY_BODY\n"
            ),
        )
        .unwrap();
    }
    let invalid = workspace_root.join(".agents/skills/invalid");
    std::fs::create_dir_all(&invalid).unwrap();
    std::fs::write(invalid.join("SKILL.md"), "invalid front matter").unwrap();
    let workspace = crate::tools::workspace::Workspace::new(&workspace_root).unwrap();
    let skills = SkillSnapshot::from_discovery(
        crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
            automatic: rustx_packages::skills::source::automatic_skill_roots(
                Some(&home),
                workspace.root(),
            ),
        })
        .discover(),
    );
    let available = crate::capabilities::AvailableToolCatalog::default();
    let availability =
        rustx_declarations::capabilities::availability::CapabilityAvailability::new();
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: []\n---\nReview");
    let plane = workflow_test_plane(1);
    let context = workflow_test_context(&plane);
    let frozen = |catalog: &WorkflowCatalog| {
        context
            .agent
            .bind_workflow_agent(
                catalog
                    .executable(&WorkflowId::parse("review").unwrap())
                    .unwrap()
                    .agent_nodes()[0]
                    .resolved
                    .as_ref()
                    .unwrap(),
            )
            .unwrap()
    };
    let child = cfg274_admit_child(
        cfg274_agent_source(),
        &agents,
        &available,
        &availability,
        &skills,
    );
    assert!(
        frozen(&child).skills.is_empty(),
        "root automatic visibility must not enter a named child"
    );
}

#[tokio::test]
async fn cfg274_enabled_run_freezes_generation_across_dependency_loss() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let mut probe = Probe::new(ToolExecutionStatus::Success);
    let release = Arc::new(tokio::sync::Notify::new());
    Arc::get_mut(&mut probe).unwrap().release = Some(release.clone());
    let source = program();
    let r1 = context(
        &plane,
        probe.clone(),
        crate::agent::AttemptLifecycle::full_access(),
    )
    .with_test_workflow(&source);
    assert_eq!(
        r1.agent.resources().capability().tool_registry().names(),
        [] as [&str; 0]
    );
    let mut started = probe.started.subscribe();
    let (_, cancellation) = workflow_cancellation();
    let running = tokio::spawn({
        let runtime = runtime.clone();
        let source = source.clone();
        let context = r1.clone();
        async move {
            runtime
                .run_foreground(
                    source.id().clone(),
                    ToolCallId::new("r1"),
                    context,
                    json!({"passed":true}),
                    cancellation,
                )
                .await
        }
    });
    started.wait_for(|count| *count == 1).await.unwrap();
    let r2 = workflow_test_context(&plane).with_test_workflow(&source);
    assert_eq!(cfg274_reasons(r2.agent.resources().workflows()).len(), 1);
    assert!(
        r1.agent
            .resources()
            .workflows()
            .executable(source.id())
            .is_ok()
    );
    release.notify_one();
    assert_eq!(running.await.unwrap().unwrap(), json!({"passed":true}));
    assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
    let r3 = context(&plane, probe, crate::agent::AttemptLifecycle::full_access())
        .with_test_workflow(&source);
    assert!(
        r3.agent
            .resources()
            .workflows()
            .executable(source.id())
            .is_ok()
    );
    assert!(
        r2.agent
            .resources()
            .workflows()
            .executable(source.id())
            .is_err()
    );
}

#[test]
fn workflow_exposure_requires_native_admission() {
    let plane = workflow_test_plane(1);
    let source = program();
    let context = context(
        &plane,
        Probe::new(ToolExecutionStatus::Success),
        crate::agent::AttemptLifecycle::full_access(),
    )
    .with_test_workflow(&source);
    let catalog = context.agent.resources().workflows();
    let workflow =
        crate::tools::native::workflow_definition(catalog.executable(source.id()).unwrap());
    let mut root_registry = ToolRegistry::new();
    crate::tools::native::register_workflow_tools(
        &mut root_registry,
        &workflow_runtime(&plane),
        catalog,
    )
    .unwrap();
    assert!(matches!(
        root_registry.preflight(&rustx_transcript::tools::types::ToolCall {
            id: ToolCallId::new("main-cannot-call-internal"),
            tool_id: definition().id,
            name: "check".into(),
            arguments: json!({"passed":true,"label":"main"}),
            arguments_error: None,
        }),
        Ok(crate::tools::executor::PreflightOutcome::Undeclared { .. })
    ));
    let ordinary = definition();
    let definitions = vec![&workflow, &ordinary];
    let mut activation = crate::capabilities::AgentActivation {
        admitted_workflows: catalog.enabled_exposures(),
        ..Default::default()
    };
    let skills = SkillSnapshot::default();
    let availability =
        rustx_declarations::capabilities::availability::CapabilityAvailability::new();
    let select = |activation: &crate::capabilities::AgentActivation| {
        let profile =
            crate::capabilities::inspect_profile(&definitions, activation, &skills, &availability)
                .unwrap();
        definitions
            .iter()
            .copied()
            .filter(|tool| {
                crate::capabilities::selection::definition_route(&profile.routes, tool).is_some_and(
                    |route| {
                        route.script
                            == rustx_declarations::capabilities::selection::RouteStatus::Allowed
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(select(&activation), [&workflow]);
    assert!(
        !select(&activation).contains(&&ordinary),
        "Workflow selection cannot grant its internal Tool directly"
    );
    activation.profile.tools.native.clear();
    assert_eq!(
        select(&activation),
        [&workflow],
        "direct Tool restrictions cannot remove independently admitted Workflow dispatch"
    );
    activation.admitted_workflows.clear();
    assert!(
        select(&activation).is_empty(),
        "disabled is suppressed for this Agent"
    );
    assert!(
        catalog.get(source.id()).is_some(),
        "inspection retains discovery"
    );
}

#[test]
fn cfg275_disabled_workflow_metadata_never_becomes_an_ordinary_agent_tool() {
    let source = program();
    let metadata = crate::tools::native::workflow_definition(&source);
    let mut profile = crate::local_runtime::config::AgentProfileDocument::default();
    profile.tools.native.insert(
        metadata.name.clone(),
        rustx_declarations::capabilities::selection::SourceExposure::Direct,
    );
    assert!(
        crate::capabilities::inspect_profile(
            &[&metadata],
            &crate::capabilities::AgentActivation {
                profile,
                ..Default::default()
            },
            &SkillSnapshot::default(),
            &rustx_declarations::capabilities::availability::CapabilityAvailability::new(),
        )
        .is_err()
    );
}

#[test]
fn tool_node_admission_is_capability_plane_selection_without_agents() {
    use {
        crate::capabilities::selection::{ToolSelectionError, resolve_selector},
        rustx_declarations::capabilities::selection::ExactToolSelector,
    };
    let github = crate::runtime::identity::McpServerId::new("github");
    let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(github.clone());
    let mut tool = definition();
    tool.name = "check".into();
    tool.id = crate::runtime::identity::ToolId::new("github-check");
    tool.origin = ToolOrigin::Mcp {
        server_id: github,
        source: None,
        annotations: None,
        plugin: None,
    };
    let available = crate::capabilities::AvailableToolCatalog::new(
        ToolRegistry::from_registrations([crate::tools::executor::ToolRegistration::plain(
            tool.clone(),
            Probe::new(ToolExecutionStatus::Success),
        )])
        .unwrap()
        .validated_registrations(),
    );
    let program = |name: &str| {
        WorkflowProgram::compile(WorkflowId::parse("verify").unwrap(), serde_json::from_value(json!({
            "description":"Source verification", "block": {
                "input":schema(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},
                    "check":{"type":"tool","selector":{"origin":"source","source_id":"github","name":name},
                        "arguments":{"type":"literal","value":{"passed":true,"label":"check"}},
                        "result":{"type":"json","schema":{"type":"object"}}},
                    "done":{"type":"return","outputs":[]}
                },"edges": [{"from":"workflow_start","to":"check"},{"from":"check","to":"done"}],}
        })).unwrap()).unwrap()
    };
    let ready: rustx_declarations::capabilities::availability::CapabilityAvailability = [(
        source.clone(),
        rustx_declarations::capabilities::availability::CapabilitySourceState::Ready,
    )]
    .into();
    let offline: rustx_declarations::capabilities::availability::CapabilityAvailability = [(
        source.clone(),
        rustx_declarations::capabilities::availability::CapabilitySourceState::Unavailable {
            reason: "offline".into(),
        },
    )]
    .into();
    let skills = SkillSnapshot::default();
    let admit = |name: &str, availability| {
        let catalog = cfg274_admit_child(
            program(name),
            &crate::runtime::subagent::AgentCatalog::empty(),
            &available,
            availability,
            &skills,
        );
        let selector = ExactToolSelector::Source {
            source_id: source.clone(),
            name: name.into(),
        };
        let selected = resolve_selector(&selector, &available, availability).cloned();
        (catalog, selector, selected)
    };

    let (catalog, selector, selected) = admit("check", &ready);
    let WorkflowAdmission::Enabled(admitted) =
        &catalog.entries().values().next().unwrap().admission
    else {
        panic!("a ready exact source Tool admits the Workflow");
    };
    assert_eq!(selected.as_ref(), Ok(&tool));
    assert_eq!(admitted.frozen_tools, BTreeMap::from([(selector, tool)]));

    for (name, availability) in [("missing", &ready), ("check", &offline)] {
        let (catalog, _, selected) = admit(name, availability);
        let refusal = selected.expect_err("the capability plane refuses this selector");
        assert!(matches!(
            (name, &refusal),
            ("missing", ToolSelectionError::ExactToolAbsent { .. })
                | ("check", ToolSelectionError::SourceUnavailable { .. })
        ));
        assert_eq!(
            cfg274_reasons(&catalog),
            [WorkflowAdmissionDiagnostic {
                path: "block.nodes.check.selector".into(),
                reason: WorkflowDependencyFailure::Tool(refusal),
            }]
        );
    }
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test]
async fn plug641_p2_workflow_source_selector_calls_raw_tool() {
    use {
        crate::capabilities::selection::{ToolSelectionError, resolve_selector},
        rustx_declarations::capabilities::selection::ExactToolSelector,
    };
    let plane = workflow_test_plane(1);
    let (peer, candidate) = crate::capabilities::prepare_workflow_plugin(&plane.dir).await;
    let available = candidate.available_tools();
    let ready = candidate.availability();
    let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(
        crate::tools::mcp::plugin_registration("cad", "tools"),
    );
    let raw_tool = "search";
    let exposed = "mcp__cad__tools__search";
    let program = |name: &str| {
        Arc::new(WorkflowProgram::compile(
            WorkflowId::parse("verify").unwrap(),
            serde_json::from_value(json!({
                "description":"Plugin source verification", "block": {
                    "input":schema(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},
                        "check":{"type":"tool","selector":{"origin":"source","source_id":source.to_string(),"name":name},
                            "arguments":{"type":"literal","value":{}}, "result":{"type":"text"}},
                        "done":{"type":"return","outputs":[]}
                    },"edges": [{"from":"workflow_start","to":"check"},{"from":"check","to":"done"}],}
            }))
            .unwrap(),
        ).unwrap())
    };
    let selector = |name: &str| ExactToolSelector::Source {
        source_id: source.clone(),
        name: name.to_owned(),
    };
    assert_eq!(
        resolve_selector(&selector(raw_tool), available, ready)
            .unwrap()
            .name,
        exposed
    );
    assert!(matches!(
        resolve_selector(&selector(exposed), available, ready),
        Err(ToolSelectionError::ExactToolAbsent { .. })
    ));

    let registrations = ToolRegistry::from_registrations(available.registrations().iter().cloned())
        .unwrap()
        .validated_registrations();
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::new(
        plane.conversation_id.clone(),
        plane.dir.path().join("workspace"),
        plane.dir.path().join("artifacts"),
    )
    .unwrap();
    let context = scoped_context(
        &plane,
        registrations,
        ready.clone(),
        full_access_lifecycle(),
        tool_runtime,
    );
    let (_, cancellation) = workflow_cancellation();
    workflow_runtime(&plane)
        .run_test_foreground(
            program(raw_tool),
            ToolCallId::new("workflow-plugin"),
            context,
            json!({}),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(peer.calls(), [raw_tool]);
}

#[test]
fn resource_authority_follows_effective_workflow_agent_selection_and_frozen_generation() {
    let plane = workflow_test_plane(1);
    let context = workflow_test_context(&plane);
    let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(
        crate::runtime::identity::McpServerId::new("github"),
    );
    let root_only = rustx_declarations::capabilities::source::ToolSourceId::Mcp(
        crate::runtime::identity::McpServerId::new("root-only"),
    );
    let resources = crate::capabilities::AvailableToolCatalog::default()
        .with_resource_sources([source.clone(), root_only.clone()].into());
    let availability = [
        (
            source.clone(),
            rustx_declarations::capabilities::availability::CapabilitySourceState::Ready,
        ),
        (
            root_only,
            rustx_declarations::capabilities::availability::CapabilitySourceState::Ready,
        ),
    ]
    .into();
    let skills = SkillSnapshot::default();
    let agents = cfg274_agents("---\ndescription: Review\ncapabilities: [extensions]\n---\nReview");
    let bind = |catalog: &WorkflowCatalog| {
        context
            .agent
            .bind_workflow_agent(
                catalog
                    .executable(&WorkflowId::parse("review").unwrap())
                    .unwrap()
                    .agent_nodes()[0]
                    .resolved
                    .as_ref()
                    .unwrap(),
            )
            .unwrap()
    };
    let original = cfg274_admit_child(
        cfg274_agent_source(),
        &agents,
        &resources,
        &availability,
        &skills,
    );
    let frozen = bind(&original);
    assert_eq!(
        frozen.tools,
        [] as [crate::runtime::subagent::resolver::ResolvedSubagentTool; 0]
    );
    assert_eq!(frozen.resource_sources, [source.clone()].into());
    assert_eq!(
        frozen
            .materialization
            .sources
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        [source.clone()].into()
    );
    let replaced = cfg274_admit_child(
        cfg274_agent_source(),
        &cfg274_agents("---\ndescription: Review\ncapabilities: []\n---\nReview"),
        &resources,
        &availability,
        &skills,
    );
    assert!(bind(&replaced).resource_sources.is_empty());
    assert!(bind(&replaced).materialization.is_empty());

    let mut tool = definition();
    tool.name = "lookup".into();
    tool.origin = ToolOrigin::Mcp {
        server_id: crate::runtime::identity::McpServerId::new("github"),
        source: None,
        annotations: None,
        plugin: None,
    };
    let with_tool = crate::capabilities::AvailableToolCatalog::metadata([tool])
        .with_resource_sources([source].into());
    let exact = cfg274_admit_child(
        cfg274_agent_source(),
        &cfg274_agents("---\ndescription: Review\ncapabilities: []\n---\nReview"),
        &with_tool,
        &availability,
        &skills,
    );
    assert_eq!(bind(&exact).tools.len(), 0);
    assert!(bind(&exact).resource_sources.is_empty());

    let later = cfg274_admit_child(
        cfg274_agent_source(),
        &agents,
        &crate::capabilities::AvailableToolCatalog::default(),
        &availability,
        &skills,
    );
    assert!(bind(&later).resource_sources.is_empty());
    assert_eq!(bind(&original), frozen);
}
