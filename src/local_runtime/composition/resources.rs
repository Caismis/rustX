use super::super::config::CurrentRuntimeConfig;
use super::super::config::CurrentRuntimeConfigError;
use super::super::configuration::AdmittedSessionConfig;
use crate::capabilities::AgentActivation;
use crate::capabilities::CapabilityCoordinator;
use crate::capabilities::CapabilityResourceInputs;
use crate::model::catalog::CredentialEnvironment;
use crate::model::invocation::ModelBindingRegistry;
use crate::runtime::resources::PreparedRuntimeResources;
use crate::runtime::resources::RuntimeResourceLoadError;
use crate::runtime::workflow::WorkflowCatalog;
use crate::runtime::workflow::WorkflowRuntime;
use crate::skills::SkillDiscoveryConfig;
use crate::tools::executor::ToolRegistry;
use crate::tools::native::NativeToolResources;
use crate::tools::native::register_native_tools;
use futures_util::future::BoxFuture;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(crate) struct LocalRuntimeResourceLoader {
    paths: AdmittedSessionConfig,
    native_resources: NativeToolResources,
    workflow_runtime: WorkflowRuntime,
    credentials: Arc<dyn CredentialEnvironment>,
}

impl LocalRuntimeResourceLoader {
    pub(super) fn new(
        paths: AdmittedSessionConfig,
        native_resources: NativeToolResources,
        credentials: Arc<dyn CredentialEnvironment>,
        workflow_runtime: WorkflowRuntime,
    ) -> Self {
        Self {
            paths,
            native_resources,
            workflow_runtime,
            credentials,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn prepare<'a>(
        &'a self,
        capability: &'a CapabilityCoordinator,
        capture: crate::local_runtime::configuration::ProspectiveSessionConfig,
        preparation_cancellation: &'a rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> BoxFuture<'a, Result<PreparedRuntimeResources, RuntimeResourceLoadError>> {
        Box::pin(async move {
            let config = capture.config.as_ref();
            let models = ModelBindingRegistry::new(
                capture
                    .models
                    .resolve(self.credentials.as_ref())
                    .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?,
            )
            .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?;
            let base_environment = config
                .tool_environment()
                .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?;
            let project_context_files = capture.project_context_files.clone();
            let managed_python = capture.managed_python.clone();
            let subagents = capture.subagents.clone();
            let main_admission = config.agent.agents.iter().cloned().collect::<BTreeSet<_>>();
            let main_catalog = subagents.selected_definitions(&main_admission);
            let mut workflows = capture.workflows.as_ref().clone();
            let mut registry = ToolRegistry::new();
            register_native_tools(
                &mut registry,
                NativeToolResources {
                    subagent_catalog: main_catalog,
                    ..self.native_resources.clone()
                },
                crate::tools::NativeToolPolicies::default(),
            )
            .map_err(|error| {
                RuntimeResourceLoadError::new(format!(
                    "cannot register candidate native tools: {error}"
                ))
            })?;
            crate::tools::native::register_workflow_sources(
                &mut registry,
                &self.workflow_runtime,
                &workflows,
            )
            .map_err(|error| {
                RuntimeResourceLoadError::new(format!(
                    "cannot register candidate Workflow Tools: {error}"
                ))
            })?;
            let skill_discovery = SkillDiscoveryConfig {
                automatic: capture.skill_sources.clone(),
            };
            let mcp_servers = session_mcp_bindings(&capture, &self.paths.credentials)
                .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?;
            let inputs = CapabilityResourceInputs {
                source_demand: admitted_source_demand(config, managed_python.clone()),
                base_tool_registry: Arc::new(registry),
                agent_activation: AgentActivation {
                    profile: config.agent.clone(),
                    running_jobs: self.native_resources.background.owns_idle_work(),
                    running_delegates: self.native_resources.subagents.as_ref().is_some_and(
                        crate::runtime::subagent::SubagentRegistry::has_running_delegates,
                    ),
                    admitted_agents: subagents.names().into_iter().cloned().collect(),
                    admitted_workflows: workflows.discovered_exposures(),
                    delegated_skills: delegated_skill_selections(config, &subagents, &workflows),
                },
                skill_discovery,
                mcp_servers,
                base_environment,
            };
            let prepared = capability
                .prepare_captured_inputs(inputs, capture.skills.clone(), preparation_cancellation)
                .await;
            let mut candidate = prepared.map_err(|error| {
                RuntimeResourceLoadError::new(format!(
                    "cannot prepare candidate capability resources: {error}"
                ))
            })?;
            validate_workflow_tool_name_collisions(&candidate, &workflows)?;
            candidate
                .admit_workflows(&mut workflows, &subagents, &self.workflow_runtime)
                .map_err(RuntimeResourceLoadError::new)?;
            let prepared = PreparedRuntimeResources::new(
                project_context_files,
                None,
                crate::context::ContextAssembly::new(),
                candidate,
            )
            .with_subagent_catalog(subagents);
            let prepared = prepared
                .with_workflow_catalog(workflows)
                .with_managed_python_catalog(managed_python);
            let prepared = prepared.with_configuration(capture.runtime_configuration(models));
            #[cfg(test)]
            super::super::agent_resources::test_support::before_publication(
                capability.current_snapshot().workspace_root(),
            )
            .await;
            Ok(prepared)
        })
    }
    pub(crate) fn prepare_runtime_catalogs(
        &self,
        mut candidate: crate::capabilities::PreparedCapabilityCandidate,
        adopted: &crate::runtime::resources::RuntimeResourceSnapshot,
    ) -> Result<PreparedRuntimeResources, String> {
        let mut workflows = adopted.workflows().clone();
        validate_workflow_tool_name_collisions(&candidate, &workflows)
            .map_err(|error| error.message)?;
        candidate.admit_workflows(&mut workflows, adopted.subagents(), &self.workflow_runtime)?;
        let prepared = adopted
            .prepare_catalog_update(candidate)
            .with_workflow_catalog(workflows);
        Ok(prepared)
    }
}

pub(in crate::local_runtime) fn admitted_source_demand(
    config: &CurrentRuntimeConfig,
    python: crate::runtime::resources::ManagedPythonCatalog,
) -> crate::capabilities::source::ToolSourceDemand {
    let mut sources: BTreeSet<_> = config.agent.tools.preparation_sources().cloned().collect();
    let mut live_mcp = BTreeSet::new();
    live_mcp.extend(config.hooks.iter().filter_map(|rule| {
        let crate::runtime::hooks::HookHandler::McpTool { server, .. } = &rule.handler else {
            return None;
        };
        crate::runtime::hooks::mcp_authority(config, rule)?;
        Some(rustx_declarations::capabilities::source::ToolSourceId::Mcp(
            server.clone(),
        ))
    }));
    sources.extend(live_mcp.iter().cloned());
    let mut demand = crate::capabilities::source::ToolSourceDemand::new(sources, python);
    demand.live_mcp = live_mcp;
    demand
}

pub(in crate::local_runtime) fn delegated_skill_selections(
    config: &CurrentRuntimeConfig,
    agents: &crate::runtime::subagent::AgentCatalog,
    workflows: &WorkflowCatalog,
) -> Vec<crate::runtime::agent_profile::AgentSkillSelection> {
    let mut selected: Vec<_> = config
        .agent
        .agents
        .iter()
        .filter_map(|name| agents.get(name))
        .map(|definition| definition.profile().skills.clone())
        .collect();
    for entry in workflows.entries().values() {
        for node in entry.source.agent_nodes() {
            if let Some(definition) = agents.get(&node.profile) {
                selected.push(definition.profile().skills.clone());
            }
        }
    }
    selected
}

pub(crate) fn captured_mcp_bindings(
    config: &CurrentRuntimeConfig,
    credentials: &crate::credentials::CredentialSnapshot,
) -> Result<crate::tools::mcp::McpServerBindings, CurrentRuntimeConfigError> {
    let mut bindings = config.mcp_bindings()?;
    for binding in bindings.values_mut() {
        if !binding.credentials.client_owned {
            binding.credentials.capture(credentials.clone());
        }
    }
    Ok(bindings)
}

pub(crate) fn session_mcp_bindings(
    capture: &crate::local_runtime::configuration::ProspectiveSessionConfig,
    credentials: &crate::credentials::CredentialSnapshot,
) -> Result<crate::tools::mcp::McpServerBindings, CurrentRuntimeConfigError> {
    let mut bindings = captured_mcp_bindings(&capture.config, credentials)?;
    bindings.extend(capture.plugin_mcp_servers.clone());
    Ok(bindings)
}

pub(crate) fn capture_plugin_mcp_bindings(
    plugins: &super::super::plugin_resources::PluginBindingSet,
    native_owns: impl Fn(&crate::runtime::identity::McpServerId) -> bool,
) -> (
    crate::tools::mcp::McpServerBindings,
    Vec<crate::runtime::capability_inspection::ResourceDiagnostic>,
) {
    let mut bindings = crate::tools::mcp::McpServerBindings::new();
    let mut diagnostics = Vec::new();
    for plugin in plugins.enabled() {
        let name = &plugin.provenance.reference.name;
        for server in plugin.active_servers() {
            let server_id = crate::tools::mcp::plugin_registration(name, &server.raw_server);
            if native_owns(&server_id) {
                diagnostics.push(crate::runtime::capability_inspection::ResourceDiagnostic::resource(
                    crate::runtime::capability_inspection::ResourceFamily::Mcp,
                    server_id.as_str(),
                    &RuntimeResourceLoadError::new(format!(
                        "A native MCP registration already owns {server_id}; this plugin server is excluded"
                    ))
                    .because("A native MCP registration owns this key; this plugin server is excluded"),
                ));
                continue;
            }
            let origin = crate::tools::mcp::PluginServerOrigin {
                provenance: plugin.provenance.clone(),
                cache_key: plugin.cache_key.storage_key(),
                reference: plugin
                    .retained
                    .as_ref()
                    .map(|retained| retained.reference.clone()),
                retained: plugin.retained.clone(),
                raw_server: server.raw_server.clone(),
            };
            let policy = plugin
                .mcp
                .get(&server.raw_server)
                .cloned()
                .unwrap_or_default();
            let binding = crate::tools::mcp::McpServerBinding::from_plugin(
                origin,
                &server.transport,
                &policy,
            );
            bindings.insert(server_id, binding);
        }
    }
    (bindings, diagnostics)
}

pub(super) fn validate_workflow_tool_name_collisions(
    candidate: &crate::capabilities::PreparedCapabilityCandidate,
    workflows: &WorkflowCatalog,
) -> Result<(), RuntimeResourceLoadError> {
    for workflow_id in workflows.entries().keys() {
        let expected_id = format!("tool-workflow-{workflow_id}");
        if workflow_id.as_str() == crate::tools::native::SUBAGENT_TOOL_NAME {
            return Err(RuntimeResourceLoadError::new(format!(
                "Workflow id {workflow_id:?} is reserved by the native subagent Tool"
            )));
        }
        if let Some(conflict) = candidate.available_tools().tools().iter().find(|tool| {
            tool.definition.name == workflow_id.as_str()
                && tool.definition.id.as_str() != expected_id
        }) {
            return Err(RuntimeResourceLoadError::new(format!(
                "Workflow id {workflow_id:?} collides with Tool {} ({})",
                conflict.definition.name, conflict.definition.id
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use rustx_declarations::capabilities::source::ToolSourceId;
    use rustx_events::runtime::subagent::SubagentName;

    #[test]
    fn ordinary_mcp_lookup_leaves_unreferenced_servers_cold() {
        use serde_json::json;

        let config: CurrentRuntimeConfig = serde_json::from_value(json!({
            "mcpServers": {"only_defined":{"command":"unused"}}
        }))
        .unwrap();
        let demand = admitted_source_demand(
            &config,
            crate::runtime::resources::ManagedPythonCatalog::default(),
        );
        assert!(demand.sources.is_empty());
        assert!(demand.live_mcp.is_empty());
    }

    #[test]
    fn hook_only_mcp_demand_is_fenced_by_the_complete_transport_and_separate_from_model_selection()
    {
        use crate::runtime::hooks::{WorkspaceHookGrant, mcp_execution_digest};
        use crate::runtime::identity::McpServerId;
        use serde_json::json;
        let workspace = PathBuf::from("/workspace");
        let server = McpServerId::new("private");
        let source = ToolSourceId::Mcp(server.clone());
        let mut config: CurrentRuntimeConfig = serde_json::from_value(json!({
            "mcpServers":{"private":{"command":"audit","args":["run"]}},
            "hooks":[{"id":"audit","phase":"stop","deadline_seconds":1000,"handler":{
                "type":"mcp_tool","server":"private","tool":"decision","arguments":{}
            }}]
        }))
        .unwrap();
        config.hook_workspace = Some(workspace.clone());
        config.hooks[0].workspace = true;
        let demand = |config: &CurrentRuntimeConfig| {
            admitted_source_demand(
                config,
                crate::runtime::resources::ManagedPythonCatalog::default(),
            )
        };
        let original = config.mcp_servers[&server].clone();
        assert!(demand(&config).live_mcp.is_empty());
        config.hook_grants.push(WorkspaceHookGrant {
            workspace: workspace.clone(),
            rule_id: "audit".into(),
            execution_digest: mcp_execution_digest(
                &workspace,
                &server,
                &original,
                &config.hooks[0],
            ),
            tool_contract_digest: Some("a".repeat(64)),
        });
        assert!(demand(&config).live_mcp.contains(&source));
        assert!(config.agent.tools.is_empty());
        for (key, value) in [
            ("command", json!("replacement")),
            ("args", json!(["other"])),
            ("cwd", json!("other")),
            ("env", json!({"X":"other"})),
            ("sensitiveEnv", json!({"X":"$REPLACEMENT"})),
            ("url", json!("https://other.example")),
            ("headers", json!({"X":"other"})),
            ("sensitiveHeaders", json!({"X":"$REPLACEMENT"})),
        ] {
            let mut changed = serde_json::to_value(&original).unwrap();
            changed[key] = value;
            config
                .mcp_servers
                .insert(server.clone(), serde_json::from_value(changed).unwrap());
            assert!(!demand(&config).sources.contains(&source), "{key}");
        }
    }

    #[test]
    fn only_root_and_hook_demand_materialize_sources_at_startup() {
        let shared = ToolSourceId::ManagedPython("shared".into());
        let mut config: CurrentRuntimeConfig = serde_json::from_value(
            serde_json::json!({"agent": {"model": {"model": "local/test"}}}),
        )
        .unwrap();
        let empty = || crate::runtime::resources::ManagedPythonCatalog::default();
        assert!(admitted_source_demand(&config, empty()).sources.is_empty());
        config.agent.agents = ["beta", "alpha"]
            .map(|name| SubagentName::parse(name).unwrap())
            .into();
        let first = admitted_source_demand(&config, empty());
        config.agent.agents.reverse();
        let second = admitted_source_demand(&config, empty());
        assert!(first.sources.is_empty());
        assert_eq!(first.sources, second.sources);
        config.agent.tools.sources.insert(
            shared.clone(),
            rustx_declarations::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
        );
        assert_eq!(
            admitted_source_demand(&config, empty()).sources,
            [shared].into()
        );
    }
}
