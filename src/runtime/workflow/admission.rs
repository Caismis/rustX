use super::{
    Arc, BTreeMap, WorkflowAdmission, WorkflowAdmissionDiagnostic, WorkflowBlockProgram,
    WorkflowCatalog, WorkflowDependencyFailure, WorkflowNodeProgram, bound_workflow_diagnostic,
    tool,
};
use crate::runtime::agent_profile::{
    AgentProfileAuthority, AgentProfileDiagnostic, AgentScope, resolve_agent_profile,
};
use rustx_declarations::runtime::permission::resource::ResourcePermissionSet;

pub(super) fn agent_entry_permission(
    node: Option<ResourcePermissionSet>,
    profile: Option<ResourcePermissionSet>,
    mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
) -> Result<rustx_declarations::runtime::permission::resource::ResourcePermissionValue, &'static str>
{
    use {
        crate::runtime::permission::{
            BuiltinPermissionAction, BuiltinToolKind, builtin_action_for,
        },
        rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{
            Ask, Default, Deny,
        },
        rustx_declarations::runtime::permission::resource::stricter_resource_permission,
    };
    let baseline = profile.unwrap_or_default().for_mode(mode);
    let Some(node) = node else {
        return Ok(baseline);
    };
    let requested = node.for_mode(mode);
    let ((Default, other) | (other, Default)) = (baseline, requested) else {
        return Ok(stricter_resource_permission(baseline, requested));
    };
    match builtin_action_for(BuiltinToolKind::ExternalOrDelegated, mode) {
        BuiltinPermissionAction::Deny => Ok(Deny),
        BuiltinPermissionAction::Review if other == Ask => Err(
            "Automatic mode cannot combine Auxiliary review with human approval. Use the same requirement for the workflow node and the agent.",
        ),
        _ => Ok(stricter_resource_permission(baseline, requested)),
    }
}

#[must_use]
pub(super) fn agent_entry_authorize_arguments(
    profile: &rustx_events::runtime::subagent::SubagentName,
    task: &str,
) -> serde_json::Value {
    serde_json::json!({
        "profile": profile.to_string(),
        "task": task,
    })
}

impl WorkflowCatalog {
    pub(crate) fn admit(
        &mut self,
        available: &crate::capabilities::AvailableToolCatalog,
        availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
        skills: &crate::skills::SkillSnapshot,
        agents: &crate::runtime::subagent::AgentCatalog,
        servers: &crate::tools::mcp::McpServerBindings,
    ) {
        self.admit_with_leaf(
            available,
            availability,
            skills,
            agents,
            servers,
            &|definition| {
                available
                    .registration(definition)
                    .is_ok_and(|registration| {
                        registration.foreground()
                            == rustx_transcript::tools::deadline::ForegroundPolicy::Leaf
                    })
            },
        );
    }

    pub(crate) fn admit_metadata(
        &mut self,
        available: &crate::capabilities::AvailableToolCatalog,
        availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
        skills: &crate::skills::SkillSnapshot,
        agents: &crate::runtime::subagent::AgentCatalog,
        native_leaves: &std::collections::BTreeSet<crate::runtime::identity::ToolId>,
    ) {
        self.admit_with_leaf(
            available,
            availability,
            skills,
            agents,
            &BTreeMap::default(),
            &|definition| native_leaves.contains(&definition.id),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn admit_with_leaf(
        &mut self,
        available: &crate::capabilities::AvailableToolCatalog,
        availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
        skills: &crate::skills::SkillSnapshot,
        agents: &crate::runtime::subagent::AgentCatalog,
        servers: &crate::tools::mcp::McpServerBindings,
        leaf: &dyn Fn(&rustx_transcript::tools::types::ToolDefinition) -> bool,
    ) {
        let workflows = self.discovered_exposures();
        let authority = AgentProfileAuthority {
            tools: available,
            availability,
            skills,
            workflows: &workflows,
            scope: AgentScope::OneShotChild,
        };
        for (id, entry) in &mut self.entries {
            if self.locations.get(id).is_some_and(|location| {
                location.scope == crate::runtime::resources::SourceScope::Session
            }) && !self.session_grants.contains(id)
            {
                entry.admission = WorkflowAdmission::Disabled(vec![WorkflowAdmissionDiagnostic {
                    path: "session.workflows".into(),
                    reason: WorkflowDependencyFailure::SessionGrantRequired,
                }]);
                continue;
            }
            let mut program = (*entry.source).clone();
            let mut diagnostics = Vec::new();
            admit_block(
                &mut program.block,
                "block",
                agents,
                &authority,
                &mut program.frozen_tools,
                &mut diagnostics,
                servers,
                leaf,
            );
            entry.admission = if diagnostics.is_empty() {
                WorkflowAdmission::Enabled(Arc::new(program))
            } else {
                let cold = diagnostics
                    .iter()
                    .all(WorkflowAdmissionDiagnostic::is_unprepared);
                diagnostics.truncate(program.policy().compile.nodes);
                if cold {
                    WorkflowAdmission::Unprepared(diagnostics)
                } else {
                    WorkflowAdmission::Disabled(diagnostics)
                }
            };
        }
    }
}

fn incompatible_contract(actual: &serde_json::Value, expected: &serde_json::Value) -> bool {
    fn supported(schema: &serde_json::Value) -> bool {
        let mut schema = schema.clone();
        if let Some(properties) = schema.as_object_mut() {
            properties.remove("$id");
            properties.remove("$schema");
        }
        super::compiler::validate_workflow_schema(&schema, "Tool contract").is_ok()
    }
    supported(actual)
        && supported(expected)
        && !super::compiler::schemas_compatible(actual, expected)
}

fn validate_contract(
    arguments: &tool::WorkflowToolArguments,
    result: &tool::WorkflowToolProjection,
    available: &crate::capabilities::AvailableToolCatalog,
    definition: &rustx_transcript::tools::types::ToolDefinition,
    path: &str,
    diagnostics: &mut Vec<WorkflowAdmissionDiagnostic>,
) {
    let tool::WorkflowToolArguments::Value { value, schema } = arguments else {
        return;
    };
    if let tool::WorkflowToolProjection::Native(super::WorkflowToolResult::Json { schema }) = result
        && let Some(output) = crate::tools::mcp::structured_output(definition)
        && incompatible_contract(output, schema)
    {
        diagnostics.push(WorkflowAdmissionDiagnostic {
            path: format!("{path}.result.schema"),
            reason: WorkflowDependencyFailure::Materialization {
                detail: format!(
                    "Result does not match the output schema of {}",
                    definition.source_local_name()
                ),
            },
        });
    }
    let problem = match value {
        super::WorkflowValue::Literal { value } => available
            .registration(definition)
            .ok()
            .and_then(|registration| registration.validated_arguments(value).err()),
        _ if definition.origin.source().is_some()
            && incompatible_contract(schema, &definition.input_schema) =>
        {
            Some(format!(
                "Arguments do not match the input schema of {}",
                definition.source_local_name()
            ))
        }
        _ => None,
    };
    if let Some(detail) = problem {
        diagnostics.push(WorkflowAdmissionDiagnostic {
            path: format!("{path}.arguments"),
            reason: WorkflowDependencyFailure::Materialization {
                detail: bound_workflow_diagnostic(detail),
            },
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn admit_block(
    block: &mut WorkflowBlockProgram,
    path: &str,
    agents: &crate::runtime::subagent::AgentCatalog,
    authority: &AgentProfileAuthority<'_>,
    tools: &mut BTreeMap<
        rustx_declarations::capabilities::selection::ExactToolSelector,
        rustx_transcript::tools::types::ToolDefinition,
    >,
    diagnostics: &mut Vec<WorkflowAdmissionDiagnostic>,
    servers: &crate::tools::mcp::McpServerBindings,
    leaf: &dyn Fn(&rustx_transcript::tools::types::ToolDefinition) -> bool,
) {
    for (id, node) in &mut block.nodes {
        let path = format!("{path}.nodes.{id}");
        match node {
            WorkflowNodeProgram::Tool {
                selector,
                arguments,
                result: projection,
                ..
            } => {
                let result = crate::capabilities::selection::resolve_selector(
                    selector,
                    authority.tools,
                    authority.availability,
                )
                .map_err(WorkflowDependencyFailure::Tool)
                .and_then(|definition| {
                    if tool::eligible(definition) && leaf(definition) {
                        Ok(definition.clone())
                    } else {
                        Err(WorkflowDependencyFailure::IneligibleTool(selector.clone()))
                    }
                });
                match result {
                    Ok(definition) => {
                        validate_contract(
                            arguments,
                            projection,
                            authority.tools,
                            &definition,
                            &path,
                            diagnostics,
                        );
                        tools.insert(selector.clone(), definition);
                    }
                    Err(reason) => diagnostics.push(WorkflowAdmissionDiagnostic {
                        path: format!("{path}.selector"),
                        reason,
                    }),
                }
            }
            WorkflowNodeProgram::Agent(agent) => {
                if let Some(definition) = agents.get(&agent.profile) {
                    let resolved = resolve_agent_profile(definition.profile(), authority);
                    diagnostics.extend(
                        resolved
                            .diagnostics
                            .iter()
                            .filter(|reason| reason.blocks_delegation())
                            .cloned()
                            .map(|reason| WorkflowAdmissionDiagnostic {
                                path: path.clone(),
                                reason: WorkflowDependencyFailure::Agent(reason),
                            }),
                    );
                    if !resolved
                        .diagnostics
                        .iter()
                        .any(AgentProfileDiagnostic::blocks_delegation)
                    {
                        match crate::runtime::subagent::resolver::FrozenAgentComposition::freeze(
                            definition,
                            &resolved,
                            authority.skills,
                            servers,
                        ) {
                            Ok(frozen) => agent.resolved = Some(Arc::new(frozen)),
                            Err(error) => diagnostics.push(WorkflowAdmissionDiagnostic {
                                path: path.clone(),
                                reason: WorkflowDependencyFailure::Materialization {
                                    detail: bound_workflow_diagnostic(error.to_string()),
                                },
                            }),
                        }
                    }
                } else {
                    diagnostics.push(WorkflowAdmissionDiagnostic {
                        path: format!("{path}.profile"),
                        reason: WorkflowDependencyFailure::Agent(
                            AgentProfileDiagnostic::AgentUnavailable {
                                name: agent.profile.clone(),
                            },
                        ),
                    });
                }
            }
            WorkflowNodeProgram::Loop { body, .. }
            | WorkflowNodeProgram::Iteration { body, .. } => admit_block(
                body,
                &format!("{path}.body"),
                agents,
                authority,
                tools,
                diagnostics,
                servers,
                leaf,
            ),
            _ => {}
        }
    }
}

pub(crate) struct InvocationResources {
    pub(crate) snapshot: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
    _generation: Option<crate::capabilities::PreparedCapabilityCandidate>,
}

impl InvocationResources {
    pub(crate) async fn prepare(
        coordinator: &crate::capabilities::CapabilityCoordinator,
        resources: &Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
        id: &rustx_transcript::runtime::workflow::WorkflowId,
        mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Result<Self, super::WorkflowRunError> {
        use super::WorkflowRunError;
        use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::Deny;
        let catalog = resources.workflows();
        let Some(entry) = catalog.entries().get(id) else {
            return Err(WorkflowRunError::InvalidProgram(format!(
                "Workflow {id} is not discovered"
            )));
        };
        let mut admitted = Self {
            snapshot: resources.clone(),
            _generation: None,
        };
        if matches!(entry.admission, WorkflowAdmission::Unprepared(_)) {
            for selector in &entry.source.tools {
                use rustx_declarations::capabilities::selection::ExactToolSelector;
                if let ExactToolSelector::Source { source_id, name } = selector
                    && let Some(binding) = resources
                        .capability()
                        .mcp_servers()
                        .get(&crate::tools::mcp::source_server_id(source_id))
                    && (binding.paused
                        || binding
                            .method_permissions(name)
                            .is_some_and(|permissions| permissions.for_mode(mode) == Deny))
                {
                    return Err(WorkflowRunError::CapabilityNotAdmitted(format!(
                        "Tool {source_id}:{name} denied"
                    )));
                }
            }
            let sources = entry.source.required_sources().cloned().collect();
            let candidate = coordinator
                .prepare_admitted_sources(resources, sources, cancellation)
                .await
                .map_err(|_| {
                    WorkflowRunError::CapabilityNotAdmitted(
                        "Workflow source preparation failed".into(),
                    )
                })?;
            let capability = coordinator
                .bind_workflow_sources(&candidate, resources.capability())
                .filter(|_| !cancellation.is_cancelled())
                .ok_or_else(|| {
                    WorkflowRunError::InvocationAuthority(
                        "Workflow source generation expired".into(),
                    )
                })?;
            let mut selected = catalog.clone();
            selected.entries.retain(|key, _| key == id);
            selected.admit(
                capability.available_tools(),
                candidate.availability(),
                capability.skills(),
                resources.subagents(),
                capability.mcp_servers(),
            );
            let program = selected.executable(id)?;
            for selector in &entry.source.tools {
                if let Ok(previous) = crate::capabilities::selection::resolve_selector(
                    selector,
                    resources.capability().available_tools(),
                    resources.capability_availability(),
                ) && program.frozen_tools.get(selector) != Some(previous)
                {
                    return Err(WorkflowRunError::IdentityChanged(
                        "Workflow source changed".into(),
                    ));
                }
            }
            let snapshot = resources
                .as_ref()
                .clone()
                .with_admitted_capability(capability, candidate.availability().clone())
                .with_workflow_catalog(selected);
            admitted = Self {
                snapshot: Arc::new(snapshot),
                _generation: Some(candidate),
            };
        }
        admitted.check_permissions(id, mode)?;
        Ok(admitted)
    }

    fn check_permissions(
        &self,
        id: &rustx_transcript::runtime::workflow::WorkflowId,
        mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    ) -> Result<(), super::WorkflowRunError> {
        use super::WorkflowRunError;
        use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::Deny;
        let program = self.snapshot.workflows().executable(id)?;
        for (node, agent) in program.agent_entries() {
            let frozen = agent
                .resolved
                .as_ref()
                .expect("admission froze every Agent");
            let permission = agent_entry_permission(
                agent.resource_permissions,
                frozen.definition().profile().permissions,
                mode,
            )
            .map_err(|reason| WorkflowRunError::ChildStart {
                node: node.into(),
                detail: reason.into(),
            })?;
            if permission == Deny {
                return Err(WorkflowRunError::ChildStart {
                    node: node.into(),
                    detail: format!(
                        "Agent {} denied by an effective resource permission",
                        agent.profile
                    ),
                });
            }
        }
        let tools = self.snapshot.capability().available_tools();
        for definition in program.frozen_tools() {
            let registration = tools
                .registration(definition)
                .map_err(WorkflowRunError::CapabilityNotAdmitted)?;
            if registration
                .resource_permissions
                .is_some_and(|set| set.for_mode(mode) == Deny)
            {
                return Err(WorkflowRunError::CapabilityNotAdmitted(format!(
                    "Tool {} denied",
                    definition.source_local_name()
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_entry_cannot_relax_native_decisions() {
        use {
            crate::runtime::permission::{
                BuiltinToolKind, PermissionDecisionKind as Decision, PermissionFacts,
                evaluate_permission,
            },
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as Mode,
            rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{
                Allow, Ask,
            },
        };
        for profile in [None, Some(ResourcePermissionSet::default())] {
            let request = ResourcePermissionSet {
                plan: Ask,
                automatic: Allow,
                full_access: Ask,
            };
            let decision = |mode| {
                evaluate_permission(&PermissionFacts {
                    mode,
                    kind: BuiltinToolKind::ExternalOrDelegated,
                    resource: agent_entry_permission(Some(request), profile, mode).unwrap(),
                })
                .kind
            };
            assert_eq!(decision(Mode::Plan), Decision::Deny);
            assert_eq!(decision(Mode::Automatic), Decision::Review);
            assert_eq!(decision(Mode::FullAccess), Decision::Ask);
        }
    }

    #[test]
    fn automatic_entry_rejects_incompatible_review_and_approval_requirements() {
        use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::Ask;
        let review = ResourcePermissionSet::default();
        let approval = ResourcePermissionSet {
            automatic: Ask,
            ..review
        };
        for (node, profile) in [(review, approval), (approval, review)] {
            use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{
                Automatic, FullAccess,
            };
            assert!(agent_entry_permission(Some(node), Some(profile), Automatic).is_err());
            assert!(agent_entry_permission(Some(node), Some(profile), FullAccess).is_ok());
        }
    }

    #[test]
    fn node_cannot_relax_explicit_agent_entry_permissions() {
        use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{
            Allow, Ask, Deny,
        };
        let profile = ResourcePermissionSet {
            plan: Deny,
            automatic: Ask,
            full_access: Allow,
        };
        let request = ResourcePermissionSet {
            plan: Allow,
            automatic: Allow,
            full_access: Deny,
        };
        let combined = |mode| agent_entry_permission(Some(request), Some(profile), mode).unwrap();
        assert_eq!(
            combined(rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Plan),
            Deny
        );
        assert_eq!(
            combined(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Automatic
            ),
            Ask
        );
        assert_eq!(
            combined(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess
            ),
            Deny
        );
    }
    use rustx_events::runtime::subagent::SubagentName;

    #[test]
    fn agent_entry_authorize_arguments_differ_by_rendered_task() {
        let profile = SubagentName::parse("reviewer").expect("profile");
        let first = agent_entry_authorize_arguments(&profile, "Review change A.");
        let second = agent_entry_authorize_arguments(&profile, "Review change B.");
        assert_ne!(
            first, second,
            "two different rendered tasks must yield different authorize payloads"
        );
        assert_eq!(first["profile"], "reviewer");
        assert_eq!(first["task"], "Review change A.");
        assert_eq!(second["profile"], "reviewer");
        assert_eq!(second["task"], "Review change B.");
    }
}
