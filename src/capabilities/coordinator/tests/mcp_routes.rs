use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::{
    NoProgress, PeerServer, RAW_TOOL, build_coordinator, empty_discovery, native_binding,
    plugin_binding,
};
use crate::capabilities::selection::{
    CodeMode, RouteStatus, SourceExposure, SourcePolicyDocument, SourceToolSelection,
};
use crate::capabilities::{CapabilityResourceInputs, CapabilitySnapshot, ToolSourceId};
use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
use crate::runtime::identity::{AttemptId, McpServerId, MessageId, ToolCallId, ToolId};
use crate::runtime::interaction::InteractionExecution;
use crate::runtime::permission::{ResourcePermissionSet, ResourcePermissionValue};
use crate::runtime::types::{ApprovalMode, CancellationReason};
use crate::runtime::{CancellationSignal, ExecutionCancellation, ManualMonotonicClock};
use crate::tools::code_mode::Directory;
use crate::tools::executor::{
    PreflightOutcome, ToolExecutionContext, ToolRegistration, ToolRegistry,
};
use crate::tools::invocation::{
    FixedLeafArguments, NativeInvocationFact, NativeInvocationScope, NativeInvocationServices,
    ProgrammaticInvocationScope, Review, invoke_fixed_leaf, resource_permission,
};
use crate::tools::mcp::fixture::FixtureServer;
use crate::tools::mcp::{RESOURCE_TOOL_NAMES, mcp_tool_id};
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::{ToolCall, ToolExecutionStatus};

fn select(inputs: &mut CapabilityResourceInputs, mode: CodeMode) {
    let tools = &mut inputs.agent_activation.profile.tools;
    tools.native.clear();
    tools.mode = mode;
    inputs.source_demand.sources = tools.preparation_sources().cloned().collect();
}

fn runtime(dir: &tempfile::TempDir, snapshot: &CapabilitySnapshot) -> ConversationToolRuntime {
    ConversationToolRuntime::new(
        snapshot.conversation_id().clone(),
        snapshot.workspace_root(),
        dir.path().join("artifacts"),
    )
    .unwrap()
}

fn context(runtime: &ConversationToolRuntime) -> ToolExecutionContext<'_> {
    ToolExecutionContext::new(
        runtime.conversation_id(),
        None,
        ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        ),
        runtime.workspace(),
        &NoProgress,
        runtime.artifacts(),
        runtime.tool_output(),
        runtime.environment(),
    )
}

fn services(runtime: &ConversationToolRuntime, mode: ApprovalMode) -> NativeInvocationServices {
    NativeInvocationServices {
        task: None,
        lifecycle: crate::agent::AttemptLifecycle::default().with_approval_mode(mode),
        runtime: runtime.clone(),
        clock: Arc::new(ManualMonotonicClock::new()),
        leaf_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        execution: InteractionExecution::Attempt {
            attempt_id: AttemptId::new("attempt"),
            turn: 1,
        },
        descendants: crate::tools::invocation::NativeChildScope::default(),
    }
}

async fn script_call(
    runtime: &ConversationToolRuntime,
    entry: &ToolRegistration,
    arguments: Value,
    mode: ApprovalMode,
    review: Review,
) -> ToolExecutionStatus {
    let parent = ToolCallOccurrenceRef::new(MessageId::new("outer"), ContentBlockIndex::new(0));
    let mut context = context(runtime);
    context.canonical_occurrence = Some(&parent);
    context.native = Some(Arc::new(services(runtime, mode)));
    let program = ProgrammaticInvocationScope::new(&context, review).unwrap();
    let mut starts = 0;
    let result = program
        .invoke_leaf(
            1,
            std::slice::from_ref(entry),
            &entry.definition,
            &arguments,
            |_, _, fact| {
                starts += usize::from(matches!(fact, NativeInvocationFact::Started));
                Ok(())
            },
            &|reason| panic!("unexpected control failure: {reason}"),
        )
        .await
        .unwrap();
    assert_eq!(
        starts,
        usize::from(!matches!(result.status, ToolExecutionStatus::Denied { .. }))
    );
    result.status
}

fn request(tool_id: ToolId, name: String, arguments: Value) -> ToolCall {
    ToolCall {
        id: ToolCallId::new("direct"),
        tool_id,
        name,
        arguments,
        arguments_error: None,
    }
}

async fn direct_call(
    registry: &ToolRegistry,
    runtime: &ConversationToolRuntime,
    call: &ToolCall,
    mode: ApprovalMode,
) -> ToolExecutionStatus {
    let PreflightOutcome::Ready(prepared) = registry.preflight(call).unwrap() else {
        panic!("expected a declared tool: {call:?}");
    };
    let services = services(runtime, mode);
    let registrations = registry.registrations();
    let cancellation = context(runtime).cancellation;
    let scope = NativeInvocationScope::new(
        &services,
        &registrations,
        runtime.environment(),
        &cancellation,
    );
    let entry = registrations
        .iter()
        .find(|entry| entry.definition.id == call.tool_id)
        .unwrap();
    invoke_fixed_leaf(
        &scope,
        prepared.invocation.id,
        &entry.definition,
        &FixedLeafArguments::Native(prepared.invocation.arguments),
        None,
        |_| Ok(()),
    )
    .await
    .unwrap()
    .result
    .status
}

fn policy(label: &str) -> SourcePolicyDocument {
    use SourceExposure::{CodeMode as Script, Direct, Disabled};
    let echo = format!("{label}-echo");
    let slow = format!("{label}-slow");
    let (exposure, override_echo) = match label {
        "direct" => (Direct, None),
        "mixed" | "exact" => (Script, Some(Direct)),
        "lazy" => (Script, None),
        "narrow" => (Direct, Some(Script)),
        "disabled" => (Disabled, Some(Direct)),
        "resources" => return SourcePolicyDocument::DIRECT_ALL,
        _ => unreachable!(),
    };
    let mut policy = SourcePolicyDocument {
        exposure,
        selection: if matches!(label, "exact" | "narrow") {
            SourceToolSelection::exact(vec![echo.clone(), slow.clone()]).unwrap()
        } else {
            SourceToolSelection::All
        },
        resources: None,
        resume_code_mode: false,
        resume_code_tools: std::collections::BTreeSet::new(),
        tool_exposure: [(slow, Disabled)].into(),
    };
    if let Some(value) = override_echo {
        policy.tool_exposure.insert(echo, value);
    }
    if label == "direct" {
        policy.tool_exposure.insert("direct-mutate".into(), Script);
        policy.tool_exposure.insert("missing".into(), Direct);
    }
    policy
}

async fn check_tools(
    registry: &ToolRegistry,
    directory: &Directory,
    runtime: &ConversationToolRuntime,
    mode: CodeMode,
    id: &McpServerId,
    label: &str,
    plugin: bool,
) {
    let eager = matches!(label, "direct" | "mixed" | "exact");
    let cancellation = context(runtime).cancellation;
    for suffix in ["echo", "mutate", "slow", "missing"] {
        let raw = if suffix == "missing" {
            suffix.to_owned()
        } else {
            format!("{label}-{suffix}")
        };
        let name = if plugin {
            format!("mcp__{label}__tools__{raw}")
        } else {
            raw.clone()
        };
        let call = request(ToolId::new(mcp_tool_id(id, &raw)), name, json!({}));
        let direct = eager && suffix == "echo" && mode != CodeMode::CodeOnly;
        if direct {
            assert_eq!(
                direct_call(registry, runtime, &call, ApprovalMode::FullAccess).await,
                ToolExecutionStatus::Success
            );
        } else {
            assert!(
                matches!(
                    registry.preflight(&call),
                    Ok(PreflightOutcome::Undeclared { .. })
                ),
                "{mode:?} {id} {raw}"
            );
        }
        let script = mode != CodeMode::Direct
            && match suffix {
                "echo" => !matches!(label, "disabled" | "resources"),
                "mutate" => matches!(label, "direct" | "mixed" | "lazy"),
                _ => false,
            };
        let namespace = if plugin {
            format!("mcp__plugin_{label}_tools")
        } else {
            format!("mcp__{id}")
        };
        let path = [namespace, raw.replace('-', "_")];
        let resolved = directory.resolve(&path, &cancellation).await;
        if !script {
            assert_eq!(
                resolved.unwrap_err().code,
                "tool_unavailable",
                "{mode:?} {id} {raw}"
            );
            continue;
        }
        let (entry, _) = resolved.unwrap();
        assert_eq!(entry.definition.source_local_name(), raw);
        assert_eq!(entry.definition.id, call.tool_id);
        if direct {
            assert!(Arc::ptr_eq(
                &entry.executor,
                &registry.executor(&call.tool_id)
            ));
        }
        if suffix == "echo" {
            let (again, _) = directory.resolve(&path, &cancellation).await.unwrap();
            assert!(Arc::ptr_eq(&entry.executor, &again.executor));
            assert_eq!(
                script_call(
                    runtime,
                    &entry,
                    json!({}),
                    ApprovalMode::FullAccess,
                    Review::ModeCleared
                )
                .await,
                ToolExecutionStatus::Success
            );
        }
    }
}

fn assert_resource_access(status: ToolExecutionStatus, allowed: bool) {
    if allowed {
        assert_eq!(status, ToolExecutionStatus::Success);
    } else {
        assert!(
            matches!(status, ToolExecutionStatus::Failed { error } if error.contains("unauthorized MCP resource server"))
        );
    }
}

async fn check_resources(
    registry: &ToolRegistry,
    directory: &Directory,
    runtime: &ConversationToolRuntime,
    mode: CodeMode,
    server: &McpServerId,
    label: &str,
    fixture: &FixtureServer,
) {
    let list = RESOURCE_TOOL_NAMES[0];
    let args = json!({"server": server.as_str()});
    let direct = matches!(label, "direct" | "resources") && mode == CodeMode::Direct;
    let script =
        matches!(label, "direct" | "mixed" | "lazy" | "resources") && mode != CodeMode::Direct;
    assert_eq!(registry.names().contains(&list), mode == CodeMode::Direct);
    if mode == CodeMode::Direct {
        let call = request(
            ToolId::new(format!("tool-{list}")),
            list.into(),
            args.clone(),
        );
        let status = direct_call(registry, runtime, &call, ApprovalMode::FullAccess).await;
        assert_resource_access(status, direct);
    }
    assert_eq!(
        fixture.resource_state.lists.load(Ordering::Acquire),
        usize::from(direct)
    );
    if mode != CodeMode::Direct {
        let (entry, _) = directory
            .resolve(&[list.into()], &context(runtime).cancellation)
            .await
            .unwrap();
        let status = script_call(
            runtime,
            &entry,
            args,
            ApprovalMode::FullAccess,
            Review::ModeCleared,
        )
        .await;
        assert_resource_access(status, script);
    }
    assert_eq!(
        fixture.resource_state.lists.load(Ordering::Acquire),
        usize::from(direct) + usize::from(script)
    );
}

fn mount_peer(
    router: axum::Router,
    label: &str,
    shutdown: &tokio_util::sync::CancellationToken,
) -> (axum::Router, FixtureServer) {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    let fixture = FixtureServer {
        tool_prefix: Some(format!("{label}-")),
        resources_supported: true,
        tools_disabled: label == "resources",
        ..Default::default()
    };
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = shutdown.child_token();
    config.sse_keep_alive = None;
    let handler = fixture.clone();
    let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
        move || Ok(handler.clone()),
        Arc::default(),
        config,
    );
    (router.nest_service(&format!("/{label}"), service), fixture)
}

async fn mixed_sources(mode: CodeMode, plugin: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let mut router = axum::Router::new();
    let mut servers = Vec::new();
    let mut peers = Vec::new();
    for label in [
        "direct",
        "mixed",
        "exact",
        "lazy",
        "narrow",
        "disabled",
        "resources",
    ] {
        let fixture;
        (router, fixture) = mount_peer(router, label, &shutdown);
        let url = format!("http://{address}/{label}");
        let (id, binding) = if plugin {
            plugin_binding(label, &url)
        } else {
            (McpServerId::new(label), native_binding(&url))
        };
        servers.push((id.clone(), binding));
        peers.push((label, id, fixture));
    }
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let (owner, mut inputs, _) = build_coordinator(&dir, &servers);
    for (label, id, _) in &peers {
        inputs
            .agent_activation
            .profile
            .tools
            .sources
            .insert(ToolSourceId::Mcp(id.clone()), policy(label));
    }
    select(&mut inputs, mode);
    let candidate = owner
        .prepare_captured_inputs(inputs, empty_discovery(), &CancellationSignal::new())
        .await
        .unwrap();
    let snapshot = candidate.configuration_snapshot(&owner.current_snapshot());
    let registry = snapshot.tool_registry();
    let directory = owner.build_code_directory(&snapshot);
    let runtime = runtime(&dir, &snapshot);
    let cancellation = context(&runtime).cancellation;
    let declarations = registry.model_definitions();
    assert_eq!(
        registry.names().contains(&"codemode"),
        mode != CodeMode::Direct
    );
    let listed = directory
        .search(&json!({"query":"echo"}), &cancellation)
        .await
        .unwrap()["tools"]
        .clone();
    if mode == CodeMode::Direct {
        assert_eq!(listed, json!([]));
    } else if mode == CodeMode::CodeOnly {
        assert_eq!(registry.names(), ["tool_search", "codemode"]);
    }
    for (label, id, fixture) in peers {
        let eager = matches!(label, "direct" | "mixed" | "exact");
        assert_eq!(
            fixture.list_tools_calls.load(Ordering::Acquire),
            usize::from(eager),
            "{mode:?} {id}"
        );
        if !eager && label != "resources" {
            assert_eq!(fixture.discover_calls.load(Ordering::Acquire), 0);
        }
        if label == "direct" {
            let source = ToolSourceId::Mcp(id.clone());
            assert_eq!(
                snapshot.tool_routes().unwrap().sources[&source].tools["missing"].direct,
                RouteStatus::UnmatchedOverride
            );
        }
        check_tools(registry, &directory, &runtime, mode, &id, label, plugin).await;
        check_resources(registry, &directory, &runtime, mode, &id, label, &fixture).await;
        let bound = eager || (matches!(label, "lazy" | "narrow") && mode != CodeMode::Direct);
        assert_eq!(
            fixture.list_tools_calls.load(Ordering::Acquire),
            usize::from(bound),
            "{mode:?} {id}"
        );
        if !bound && label != "resources" {
            assert_eq!(fixture.discover_calls.load(Ordering::Acquire), 0);
        }
    }
    assert_eq!(registry.model_definitions(), declarations);
    candidate.retire_uncommitted().await;
    shutdown.cancel();
    task.abort();
}

#[tokio::test]
async fn mixed_mcp_routes_share_one_catalog_and_keep_resources_server_scoped() {
    for mode in [CodeMode::Direct, CodeMode::Hybrid, CodeMode::CodeOnly] {
        for plugin in [false, true] {
            mixed_sources(mode, plugin).await;
        }
    }
}

#[tokio::test]
async fn missing_exact_name_blocks_admission_or_first_use_without_partial_dispatch() {
    for plugin in [false, true] {
        let peer = PeerServer::start(RAW_TOOL).await;
        let (id, binding) = if plugin {
            plugin_binding("cad", &peer.endpoint)
        } else {
            (
                McpServerId::new("standalone"),
                native_binding(&peer.endpoint),
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let (owner, mut inputs, _) = build_coordinator(&dir, &[(id.clone(), binding)]);
        for exposure in [SourceExposure::Direct, SourceExposure::CodeMode] {
            inputs.agent_activation.profile.tools.sources.insert(
                ToolSourceId::Mcp(id.clone()),
                SourcePolicyDocument {
                    exposure,
                    selection: SourceToolSelection::exact(vec![RAW_TOOL.into(), "stale".into()])
                        .unwrap(),
                    resources: None,
                    resume_code_mode: false,
                    resume_code_tools: std::collections::BTreeSet::new(),
                    tool_exposure: std::collections::BTreeMap::default(),
                },
            );
            select(&mut inputs, CodeMode::CodeOnly);
            let result = owner
                .prepare_captured_inputs(
                    inputs.clone(),
                    empty_discovery(),
                    &CancellationSignal::new(),
                )
                .await;
            if exposure == SourceExposure::Direct {
                assert!(
                    matches!(result, Err(crate::capabilities::CapabilityPreparationError::ToolActivation(reason))
                    if reason.contains("ExactToolAbsent") && reason.contains("stale"))
                );
            } else {
                let candidate = result.unwrap();
                let snapshot = candidate.configuration_snapshot(&owner.current_snapshot());
                let directory = owner.build_code_directory(&snapshot);
                let cancellation = context(&runtime(&dir, &snapshot)).cancellation;
                let error = directory
                    .resolve(&[format!("mcp__{id}"), RAW_TOOL.into()], &cancellation)
                    .await
                    .unwrap_err();
                assert_eq!(error.code, "exact_tool_absent");
                assert!(error.message.contains("stale"));
                candidate.retire_uncommitted().await;
            }
            assert_eq!(peer.calls().len(), 0);
        }
    }
}

async fn check_plugin_python_default(
    entry: &ToolRegistration,
    binding: &crate::tools::mcp::McpServerBinding,
    runtime: &ConversationToolRuntime,
    peer: &PeerServer,
) {
    let mut python = binding.clone();
    python.transport = crate::tools::mcp::McpTransportConfig::PluginPython;
    let managed = crate::tools::mcp::with_binding_permissions(
        entry.definition.clone(),
        entry.executor.clone(),
        &python,
    );
    let call = request(
        managed.definition.id.clone(),
        managed.definition.name.clone(),
        json!({}),
    );
    let mut registry = ToolRegistry::new();
    registry.register_registration(managed).unwrap();
    let before = peer.calls().len();
    assert!(matches!(
        direct_call(&registry, runtime, &call, ApprovalMode::Automatic).await,
        ToolExecutionStatus::Denied { .. }
    ));
    assert_eq!(peer.calls().len(), before);
}

async fn check_permissions(
    runtime: &ConversationToolRuntime,
    registry: &ToolRegistry,
    entry: &ToolRegistration,
    peer: &PeerServer,
    expected: ResourcePermissionSet,
    lazy: bool,
) {
    use ResourcePermissionValue::{Ask, Deny};
    let definition = &entry.definition;
    assert_eq!(definition.source_local_name(), RAW_TOOL);
    assert_eq!(entry.resource_permissions, Some(expected));
    let direct = request(definition.id.clone(), definition.name.clone(), json!({}));
    let prepared = match registry.preflight(&direct).unwrap() {
        PreflightOutcome::Ready(prepared) if !lazy => Some(prepared),
        PreflightOutcome::Undeclared { .. } if lazy => None,
        other => panic!("unexpected direct resolution {other:?}"),
    };
    for mode in [
        ApprovalMode::Plan,
        ApprovalMode::Automatic,
        ApprovalMode::FullAccess,
    ] {
        let permission = expected.for_mode(mode);
        if let Some(prepared) = &prepared {
            assert_eq!(resource_permission(prepared, None, mode), permission);
            let allowed = permission == ResourcePermissionValue::Allow
                || (permission == ResourcePermissionValue::Default
                    && matches!(mode, ApprovalMode::Automatic | ApprovalMode::FullAccess));
            let before = peer.calls().len();
            let status = direct_call(registry, runtime, &direct, mode).await;
            if allowed {
                assert_eq!(status, ToolExecutionStatus::Success);
            } else {
                assert!(
                    matches!(status, ToolExecutionStatus::Denied { .. }),
                    "{mode:?} {permission:?}: {status:?}"
                );
            }
            assert_eq!(peer.calls().len(), before + usize::from(allowed));
        }
        for review in [Review::ModeCleared, Review::HumanApproved] {
            let before = peer.calls().len();
            let status = script_call(runtime, entry, json!({}), mode, review).await;
            let needs_plan_approval =
                mode == ApprovalMode::Plan && permission == ResourcePermissionValue::Default;
            let blocked = permission == Deny
                || (review == Review::ModeCleared && (permission == Ask || needs_plan_approval));
            if blocked {
                let ToolExecutionStatus::Denied { reason } = status else {
                    panic!("{mode:?} {review:?} {permission:?} should block dispatch: {status:?}");
                };
                assert!(reason.contains(if needs_plan_approval {
                    "elevation_reason"
                } else if permission == Ask {
                    "Human approval"
                } else {
                    "denied"
                }));
            } else {
                assert_eq!(status, ToolExecutionStatus::Success);
            }
            let calls = peer.calls();
            assert_eq!(calls.len(), before + usize::from(!blocked));
            assert!(calls.iter().all(|name| name == RAW_TOOL));
        }
    }
}

fn permission_matrix() -> (
    ResourcePermissionSet,
    ResourcePermissionSet,
    ResourcePermissionSet,
) {
    use ResourcePermissionValue::{Allow, Ask, Deny};
    let native_policy = ResourcePermissionSet {
        plan: Deny,
        automatic: Ask,
        full_access: Allow,
    };
    let plugin_policy = ResourcePermissionSet {
        plan: Allow,
        automatic: Deny,
        full_access: Ask,
    };
    let exact_policy = ResourcePermissionSet {
        plan: Ask,
        automatic: Allow,
        full_access: Deny,
    };
    (native_policy, plugin_policy, exact_policy)
}

#[tokio::test]
async fn same_raw_name_keeps_server_and_exact_permissions_across_reviews_and_reset() {
    use ApprovalMode::{Automatic, FullAccess, Plan};
    use ResourcePermissionValue::Deny;
    let standalone = PeerServer::start(RAW_TOOL).await;
    let plugin = PeerServer::start(RAW_TOOL).await;
    let native_id = McpServerId::new("standalone");
    let (plugin_id, binding) = plugin_binding("cad", &plugin.endpoint);
    let dir = tempfile::tempdir().unwrap();
    let (owner, mut inputs, _) = build_coordinator(
        &dir,
        &[
            (native_id.clone(), native_binding(&standalone.endpoint)),
            (plugin_id.clone(), binding),
        ],
    );
    let (native_policy, plugin_policy, exact_policy) = permission_matrix();
    let peers = [
        (&native_id, &standalone, native_policy),
        (&plugin_id, &plugin, plugin_policy),
    ];
    for (id, _, policy) in peers {
        inputs.mcp_servers.get_mut(id).unwrap().permissions = Some(policy);
    }
    let runtime = runtime(&dir, &owner.current_snapshot());
    let cancellation = context(&runtime).cancellation;
    for overrides in [
        [None, None],
        [Some(plugin_policy), Some(native_policy)],
        [Some(ResourcePermissionSet::default()), Some(exact_policy)],
        [Some(exact_policy), Some(ResourcePermissionSet::default())],
        [None, None],
    ] {
        for ((id, _, _), policy) in peers.into_iter().zip(overrides) {
            let permissions = &mut inputs.mcp_servers.get_mut(id).unwrap().tool_permissions;
            permissions.clear();
            if let Some(policy) = policy {
                permissions.insert(RAW_TOOL.into(), policy);
            }
        }
        for exposure in [SourceExposure::Direct, SourceExposure::CodeMode] {
            let lazy = exposure == SourceExposure::CodeMode;
            for policy in inputs.agent_activation.profile.tools.sources.values_mut() {
                policy.exposure = exposure;
            }
            select(&mut inputs, CodeMode::Hybrid);
            let candidate = owner
                .prepare_captured_inputs(
                    inputs.clone(),
                    empty_discovery(),
                    &CancellationSignal::new(),
                )
                .await
                .unwrap();
            let mut snapshot = candidate.configuration_snapshot(&owner.current_snapshot());
            for ((id, peer, inherited), exact) in peers.into_iter().zip(overrides) {
                let policy = exact.unwrap_or(inherited);
                let namespace = if id == &plugin_id {
                    "mcp__plugin_cad_tools".to_owned()
                } else {
                    format!("mcp__{id}")
                };
                let path = [namespace, RAW_TOOL.into()];
                if let Some(mode) = [Plan, Automatic, FullAccess]
                    .into_iter()
                    .find(|mode| policy.for_mode(*mode) == Deny)
                {
                    Arc::make_mut(&mut snapshot).permission_mode = mode;
                    let denied = owner.build_code_directory(&snapshot);
                    assert_eq!(
                        denied.resolve(&path, &cancellation).await.unwrap_err().code,
                        "tool_unavailable"
                    );
                }
                Arc::make_mut(&mut snapshot).permission_mode = if policy.automatic == Deny {
                    Plan
                } else {
                    Automatic
                };
                let directory = owner.build_code_directory(&snapshot);
                let (entry, _) = directory.resolve(&path, &cancellation).await.unwrap();
                assert_eq!(entry.definition.id, ToolId::new(mcp_tool_id(id, RAW_TOOL)));
                if id == &plugin_id && policy.automatic == ResourcePermissionValue::Default && !lazy
                {
                    check_plugin_python_default(&entry, &inputs.mcp_servers[id], &runtime, peer)
                        .await;
                }
                check_permissions(
                    &runtime,
                    snapshot.tool_registry(),
                    &entry,
                    peer,
                    policy,
                    lazy,
                )
                .await;
            }
            candidate.retire_uncommitted().await;
        }
    }
}

#[tokio::test]
async fn a_denied_sole_source_removes_both_code_mode_tools_at_admission() {
    let server = PeerServer::start(RAW_TOOL).await;
    let id = McpServerId::new("standalone");
    let mut binding = native_binding(&server.endpoint);
    binding.resources = false;
    binding.permissions = Some(permission_matrix().0);
    let dir = tempfile::tempdir().unwrap();
    let (owner, mut inputs, _) = build_coordinator(&dir, &[(id, binding)]);
    for exposure in [SourceExposure::CodeMode, SourceExposure::Direct] {
        for policy in inputs.agent_activation.profile.tools.sources.values_mut() {
            policy.exposure = exposure;
        }
        select(&mut inputs, CodeMode::Hybrid);
        let candidate = owner
            .prepare_captured_inputs(
                inputs.clone(),
                empty_discovery(),
                &CancellationSignal::new(),
            )
            .await
            .unwrap();
        let base = candidate.configuration_snapshot(&owner.current_snapshot());
        for mode in [ApprovalMode::Plan, ApprovalMode::FullAccess] {
            let mut snapshot = base.as_ref().clone();
            snapshot.permission_mode = mode;
            snapshot.restrict_code_mode();
            for wrapper in ["codemode", "tool_search"] {
                assert_eq!(
                    snapshot.tool_registry().names().contains(&wrapper),
                    mode == ApprovalMode::FullAccess,
                    "{exposure:?} {mode:?}"
                );
            }
        }
        candidate.retire_uncommitted().await;
    }
}
