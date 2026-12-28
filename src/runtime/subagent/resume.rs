//! An inactive conversation reuses the original definitions. A later role can
//! remove a route or make a command foreground-only, but cannot add authority.

use super::{ResolvedSubagentSpec, ResolvedSubagentTool};
use crate::capabilities::selection::{
    RouteStatus, SourceExposure, SourcePolicyDocument, SourceRoutes, SourceToolSelection,
    ToolRoute, definition_route,
};
use crate::runtime::agent_profile::ResolvedAgentProfile;
use crate::tools::types::TerminalPolicy;

fn narrow(route: &mut ToolRoute, current: Option<&ToolRoute>) {
    for (status, allowed) in [
        (&mut route.direct, current.map(|r| r.direct)),
        (&mut route.script, current.map(|r| r.script)),
    ] {
        if *status == RouteStatus::Allowed && allowed != Some(RouteStatus::Allowed) {
            *status = allowed.unwrap_or(RouteStatus::Disabled);
        }
    }
}

// A pending source has no frozen list of methods. Intersect the two raw-name
// policies before discovery, including exclusions from either generation.
fn narrow_pending(
    policy: &mut SourcePolicyDocument,
    current: &SourcePolicyDocument,
    routes: &SourceRoutes,
) -> bool {
    let names = if routes.status == RouteStatus::Allowed {
        Some(
            routes
                .tools
                .iter()
                .filter(|(_, route)| route.script == RouteStatus::Allowed)
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>(),
        )
    } else {
        match (&policy.selection, &current.selection) {
            (SourceToolSelection::Exact(names), _) | (_, SourceToolSelection::Exact(names)) => {
                Some(names.as_slice().to_vec())
            }
            _ => None,
        }
    };
    if let Some(mut names) = names {
        names.retain(|raw| {
            policy.exposure_for(raw) == SourceExposure::CodeMode
                && current.exposure_for(raw) != SourceExposure::Disabled
        });
        if names.is_empty() {
            return false;
        }
        policy.selection = SourceToolSelection::exact(names).expect("unique source tool names");
        policy.tool_exposure.clear();
        policy.exposure = SourceExposure::CodeMode;
    } else {
        for (raw, exposure) in &current.tool_exposure {
            if *exposure == SourceExposure::Disabled {
                policy.tool_exposure.insert(raw.clone(), *exposure);
            }
        }
    }
    policy.demands(SourceExposure::CodeMode)
}

fn narrow_source(
    frozen: &mut SourceRoutes,
    policy: &mut SourcePolicyDocument,
    current: &SourceRoutes,
    grant: &SourcePolicyDocument,
) -> bool {
    use RouteStatus::{Allowed, Pending};
    if !matches!(current.status, Allowed | Pending) || !grant.is_enabled() {
        return false;
    }
    narrow(&mut frozen.resources, Some(&current.resources));
    if !frozen.resources.reachable() {
        policy.resources = Some(false);
    }
    if frozen.status == Pending {
        return narrow_pending(policy, grant, current);
    }
    for (raw, route) in &mut frozen.tools {
        if current.status == Pending && grant.exposure_for(raw) == SourceExposure::CodeMode {
            route.direct = RouteStatus::ScriptOnly;
        } else {
            narrow(route, current.tools.get(raw));
        }
    }
    frozen.resources.reachable() || frozen.tools.values().any(|route| route.reachable())
}

pub(super) fn intersect(spec: &mut ResolvedSubagentSpec, current: &ResolvedAgentProfile) {
    use TerminalPolicy::{Background, Foreground, Off};
    let selection = &mut spec.selection;
    selection.terminal = match (selection.terminal, current.terminal) {
        (Off, _) | (_, Off) => Off,
        (Background, Background) => Background,
        _ => Foreground,
    };
    selection
        .hooks
        .retain(|id, digest| current.hooks.get(id) == Some(digest));
    spec.skills
        .retain(|skill| current.skills.contains(&skill.catalog_entry.name));
    if current.extensions.todo().is_none() && spec.extensions.todo().is_some() {
        spec.extensions = spec.extensions.agent_status().cloned().map_or_else(
            crate::extensions::NativeAgentExtensions::none,
            crate::extensions::NativeAgentExtensions::with_agent_status,
        );
    }
    let routes = &mut selection.routes;
    for (name, route) in &mut routes.native {
        narrow(route, current.routes.native.get(name));
    }
    for (id, route) in &mut routes.registered {
        narrow(route, current.routes.registered.get(id));
    }
    selection.tools.native.retain(|name, _| {
        current
            .tool_selection
            .native
            .get(name)
            .is_some_and(|exposure| *exposure != SourceExposure::Disabled)
    });
    routes.sources.retain(|id, source| {
        let (Some(policy), Some(allowed), Some(grant)) = (
            selection.tools.sources.get_mut(id),
            current.routes.sources.get(id),
            current.tool_selection.sources.get(id),
        ) else {
            return false;
        };
        narrow_source(source, policy, allowed, grant)
    });
    selection
        .tools
        .sources
        .retain(|id, _| routes.sources.contains_key(id));
    spec.materialization
        .sources
        .retain(|id, _| routes.sources.contains_key(id));
    spec.resource_sources.retain(|id| {
        current.resource_sources.contains(id)
            && routes
                .sources
                .get(id)
                .is_some_and(|source| source.resources.reachable())
    });
    spec.tools.retain_mut(|tool| {
        if !definition_route(routes, tool.definition()).is_some_and(|route| route.reachable()) {
            return false;
        }
        if let ResolvedSubagentTool::Builtin { definition, .. } = tool {
            crate::tools::native::project_bash_definition(definition, selection.terminal, false);
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::selection::{SourceDemand, ToolOwner};

    #[test]
    fn pending_resume_only_discovers_names_permitted_at_both_cuts() {
        let mut policy = SourcePolicyDocument::DIRECT_ALL;
        policy.restrict_to_code();
        policy
            .tool_exposure
            .insert("write".into(), SourceExposure::Disabled);
        let mut current = SourcePolicyDocument::direct(
            SourceToolSelection::exact(vec!["write".into(), "inspect".into()]).unwrap(),
        );
        current.restrict_to_code();
        let route = SourceRoutes {
            exposure: SourceExposure::CodeMode,
            demand: SourceDemand::Lazy,
            status: RouteStatus::Pending,
            script: RouteStatus::Pending,
            tools: std::collections::BTreeMap::new(),
            resources: ToolRoute::blocked(
                ToolOwner::McpResources,
                None,
                RouteStatus::MissingDependency,
            ),
        };
        assert!(narrow_pending(&mut policy, &current, &route));
        assert_eq!(policy.exposure_for("inspect"), SourceExposure::CodeMode);
        for raw in ["write", "other"] {
            assert_eq!(policy.exposure_for(raw), SourceExposure::Disabled);
        }
        current
            .tool_exposure
            .insert("inspect".into(), SourceExposure::Disabled);
        assert!(!narrow_pending(&mut policy, &current, &route));
    }
}
