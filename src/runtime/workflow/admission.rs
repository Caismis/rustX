use super::{
    Arc, BTreeMap, WorkflowAdmission, WorkflowAdmissionDiagnostic, WorkflowBlockProgram,
    WorkflowCatalog, WorkflowDependencyFailure, WorkflowNodeProgram, bound_workflow_diagnostic,
    tool,
};
use crate::runtime::agent_profile::{
    AgentProfileAuthority, AgentProfileDiagnostic, AgentScope, resolve_agent_profile,
};
use crate::runtime::permission::ResourcePermissionSet;

#[must_use]
pub(super) fn effective_agent_entry_resource_permissions(
    node: Option<ResourcePermissionSet>,
    profile: Option<ResourcePermissionSet>,
) -> Option<ResourcePermissionSet> {
    use crate::runtime::permission::{
        BuiltinPermissionAction, BuiltinToolKind, ExecutionPermissionMode as Mode,
        ResourcePermissionValue::{Ask, Default, Deny},
        builtin_action_for, stricter_resource_permission,
    };
    let Some(node) = node else { return profile };
    let profile = profile.unwrap_or_default();
    let restrict = |mode| {
        let baseline = profile.for_mode(mode);
        let requested = node.for_mode(mode);
        let ((Default, other) | (other, Default)) = (baseline, requested) else {
            return stricter_resource_permission(baseline, requested);
        };
        match builtin_action_for(BuiltinToolKind::ExternalOrDelegated, mode) {
            // Workflow Agent entry never supplies an elevation reason.
            BuiltinPermissionAction::Elevate => Deny,
            // A single permission cannot require both Auxiliary review and human approval.
            BuiltinPermissionAction::Review if other == Ask => Deny,
            _ => stricter_resource_permission(baseline, requested),
        }
    };
    Some(ResourcePermissionSet {
        plan: restrict(Mode::Plan),
        automatic: restrict(Mode::Automatic),
        full_access: restrict(Mode::FullAccess),
    })
}

#[must_use]
pub(super) fn agent_entry_authorize_arguments(
    profile: &crate::runtime::subagent::SubagentName,
    task: &str,
) -> serde_json::Value {
    serde_json::json!({
        "agent": profile.to_string(),
        "task": task,
    })
}

/// Check both routes, including future names selected by an All policy.
pub(crate) fn validate_agent_limits(
    base: &crate::runtime::agent_profile::AgentProfile,
    requested: &crate::runtime::agent_profile::AgentProfile,
    skills: Option<&crate::skills::SkillSnapshot>,
) -> Result<(), String> {
    use crate::capabilities::selection::{CodeMode, SourceExposure, SourceToolSelection};
    let parent = &base.tools;
    let child = &requested.tools;
    let permits = |before: SourceExposure, after: SourceExposure| {
        let routes = |mode, exposure| {
            (
                mode != CodeMode::CodeOnly && exposure == SourceExposure::Direct,
                mode != CodeMode::Direct && exposure != SourceExposure::Disabled,
            )
        };
        let (direct, script) = routes(parent.mode, before);
        let (want_direct, want_script) = routes(child.mode, after);
        (!want_direct || direct)
            && (!want_script || script)
            && (after == SourceExposure::Disabled || before != SourceExposure::Disabled)
    };
    if parent.mode == CodeMode::Direct && child.mode != CodeMode::Direct {
        return Err("Workflow cannot enable Code Mode for this agent".into());
    }
    // Jobs and resource helpers use the automatic route, which is script-only in Hybrid.
    let exposes_helpers = child.mode == CodeMode::Direct && parent.mode != CodeMode::Direct;
    if exposes_helpers && child.native.get("bash") == Some(&SourceExposure::Direct) {
        return Err("Workflow exceeds agent access to job controls".into());
    }
    for (name, exposure) in &child.native {
        if !permits(
            parent
                .native
                .get(name)
                .copied()
                .unwrap_or(SourceExposure::Disabled),
            *exposure,
        ) {
            return Err(format!("Workflow exceeds agent access to {name}"));
        }
    }
    for (id, policy) in child
        .sources
        .iter()
        .filter(|(_, policy)| policy.is_enabled())
    {
        let denied = || format!("Workflow exceeds agent access to {id}");
        let limit = parent
            .sources
            .get(id)
            .filter(|p| p.is_enabled())
            .ok_or_else(denied)?;
        if policy.allows_resources()
            && (!limit.allows_resources()
                || !permits(limit.exposure, policy.exposure)
                || exposes_helpers && policy.exposure == SourceExposure::Direct)
        {
            return Err(denied());
        }
        let within = |name: &String| permits(limit.exposure_for(name), policy.exposure_for(name));
        let valid = match &policy.selection {
            SourceToolSelection::Exact(names) => names.as_slice().iter().all(within),
            SourceToolSelection::All => {
                limit.selection == SourceToolSelection::All
                    && permits(limit.exposure, policy.exposure)
                    && limit
                        .tool_exposure
                        .keys()
                        .chain(policy.tool_exposure.keys())
                        .all(within)
            }
        };
        if !valid {
            return Err(denied());
        }
    }
    for name in requested.skills.names() {
        use crate::runtime::agent_profile::AgentSkillSelection;
        let allowed = match &base.skills {
            AgentSkillSelection::Exact(names) => names.contains(name),
            AgentSkillSelection::All => skills.is_none_or(|catalog| {
                catalog
                    .packages()
                    .iter()
                    .any(|package| package.name() == name && base.skills.selects_package(package))
            }),
        };
        if !allowed {
            return Err(format!("Workflow exceeds agent access to skill {name}"));
        }
    }
    Ok(())
}

impl WorkflowCatalog {
    pub(crate) fn admit(
        &mut self,
        available: &crate::capabilities::AvailableToolCatalog,
        availability: &crate::capabilities::CapabilityAvailability,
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
                        registration.foreground() == crate::tools::deadline::ForegroundPolicy::Leaf
                    })
            },
        );
    }

    pub(crate) fn admit_metadata(
        &mut self,
        available: &crate::capabilities::AvailableToolCatalog,
        availability: &crate::capabilities::CapabilityAvailability,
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
        availability: &crate::capabilities::CapabilityAvailability,
        skills: &crate::skills::SkillSnapshot,
        agents: &crate::runtime::subagent::AgentCatalog,
        servers: &crate::tools::mcp::McpServerBindings,
        leaf: &dyn Fn(&crate::tools::types::ToolDefinition) -> bool,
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
                    path: "agent.workflows".into(),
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
                diagnostics.truncate(program.policy().compile.nodes);
                WorkflowAdmission::Disabled(diagnostics)
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn admit_block(
    block: &mut WorkflowBlockProgram,
    path: &str,
    agents: &crate::runtime::subagent::AgentCatalog,
    authority: &AgentProfileAuthority<'_>,
    tools: &mut BTreeMap<
        crate::capabilities::selection::ExactToolSelector,
        crate::tools::types::ToolDefinition,
    >,
    diagnostics: &mut Vec<WorkflowAdmissionDiagnostic>,
    servers: &crate::tools::mcp::McpServerBindings,
    leaf: &dyn Fn(&crate::tools::types::ToolDefinition) -> bool,
) {
    for (id, node) in &mut block.nodes {
        let path = format!("{path}.nodes.{id}");
        match node {
            WorkflowNodeProgram::Tool { selector, .. } => {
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
                    agent.resource_permissions = effective_agent_entry_resource_permissions(
                        agent.resource_permissions,
                        definition.profile().permissions,
                    );
                    let profile = agent.selection.effective_profile(definition);
                    if let Err(detail) = validate_agent_limits(
                        definition.profile(),
                        &profile,
                        Some(authority.skills),
                    ) {
                        diagnostics.push(WorkflowAdmissionDiagnostic {
                            path,
                            reason: WorkflowDependencyFailure::Materialization {
                                detail: bound_workflow_diagnostic(detail),
                            },
                        });
                        continue;
                    }
                    let resolved = resolve_agent_profile(&profile, authority);
                    diagnostics.extend(resolved.diagnostics.iter().cloned().map(|reason| {
                        WorkflowAdmissionDiagnostic {
                            path: path.clone(),
                            reason: WorkflowDependencyFailure::Agent(reason),
                        }
                    }));
                    if resolved.diagnostics.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_entry_cannot_relax_native_decisions() {
        use crate::runtime::permission::{
            BuiltinToolKind, ExecutionPermissionMode as Mode, PermissionDecisionKind as Decision,
            PermissionFacts,
            ResourcePermissionValue::{Allow, Ask},
            evaluate_permission,
        };
        for profile in [None, Some(ResourcePermissionSet::default())] {
            let request = ResourcePermissionSet {
                plan: Ask,
                automatic: Allow,
                full_access: Ask,
            };
            let effective =
                effective_agent_entry_resource_permissions(Some(request), profile).unwrap();
            let decision = |mode| {
                evaluate_permission(&PermissionFacts {
                    mode,
                    kind: BuiltinToolKind::ExternalOrDelegated,
                    resource: effective.for_mode(mode),
                    elevation_reason: None,
                    bash: None,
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
        use crate::runtime::permission::ResourcePermissionValue::{Ask, Deny};
        let review = ResourcePermissionSet::default();
        let approval = ResourcePermissionSet {
            automatic: Ask,
            ..review
        };
        for (node, profile) in [(review, approval), (approval, review)] {
            let combined =
                effective_agent_entry_resource_permissions(Some(node), Some(profile)).unwrap();
            assert_eq!(combined.automatic, Deny);
        }
    }

    #[test]
    fn node_cannot_relax_explicit_agent_entry_permissions() {
        use crate::runtime::permission::ResourcePermissionValue::{Allow, Ask, Deny};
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
        assert_eq!(
            effective_agent_entry_resource_permissions(Some(request), Some(profile)),
            Some(ResourcePermissionSet {
                plan: Deny,
                automatic: Ask,
                full_access: Deny
            })
        );
    }
    use crate::runtime::subagent::SubagentName;

    #[test]
    fn agent_entry_authorize_arguments_differ_by_rendered_task() {
        let profile = SubagentName::parse("reviewer").expect("profile");
        let first = agent_entry_authorize_arguments(&profile, "Review change A.");
        let second = agent_entry_authorize_arguments(&profile, "Review change B.");
        assert_ne!(
            first, second,
            "two different rendered tasks must yield different authorize payloads"
        );
        assert_eq!(first["agent"], "reviewer");
        assert_eq!(first["task"], "Review change A.");
        assert_eq!(second["agent"], "reviewer");
        assert_eq!(second["task"], "Review change B.");
    }
}
