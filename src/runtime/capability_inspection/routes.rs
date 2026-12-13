//! Display evidence for a frozen route. Only the selection owner decides
//! reachability. This layer joins its decisions to public binding and policy
//! metadata without retaining transports, credentials or executable handles.
use std::collections::BTreeMap;

use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::{
    RouteStatus, SourceDemand, SourceExposure, ToolOwner, ToolRoute, ToolRouteProjection,
};
use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::runtime::identity::ToolId;
use crate::runtime::permission::{
    ExecutionPermissionMode, ResourcePermissionSet, resolve_resource_permission,
};
use crate::runtime::resources::ManagedPythonCatalog;
use crate::tools::mcp::McpServerBindings;
use rustx_types::plugins::PluginProvenance;
use serde::{Deserialize, Serialize};

use super::{AgentInspection, CapabilityInspection};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EffectiveToolRoutes {
    pub native: BTreeMap<String, EffectiveToolRoute>,
    pub registered: BTreeMap<ToolId, EffectiveToolRoute>,
    pub sources: BTreeMap<ToolSourceId, EffectiveSourceRoutes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EffectiveSourceRoutes {
    pub exposure: SourceExposure,
    pub demand: SourceDemand,
    pub status: RouteStatus,
    pub script: RouteStatus,
    pub tools: BTreeMap<String, EffectiveToolRoute>,
    pub resources: EffectiveToolRoute,
    /// Per-helper exceptions use the helper's native name, never a rendered alias.
    pub resource_tools: BTreeMap<String, EffectiveToolRoute>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<PluginProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EffectiveToolRoute {
    pub owner: ToolOwner,
    pub configured: Option<SourceExposure>,
    pub direct: RouteStatus,
    pub script: RouteStatus,
    pub origin: ExposureOrigin,
    /// Absence means that the relevant binding is unknown or target-dependent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<ResourcePermissionSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_origins: Option<PermissionOrigins>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExposureOrigin {
    Configured,
    Inherited,
    Automatic,
    Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOrigin {
    ModeDefault,
    Source,
    ExactTool,
    Workflow,
    WorkflowNode,
    Profile,
    Registration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionOrigins {
    pub plan: PermissionOrigin,
    pub automatic: PermissionOrigin,
    pub full_access: PermissionOrigin,
}

impl From<&ToolRoute> for EffectiveToolRoute {
    fn from(route: &ToolRoute) -> Self {
        let origin = match (route.owner, route.configured) {
            (_, Some(_)) => ExposureOrigin::Configured,
            (ToolOwner::Source, None) => ExposureOrigin::Inherited,
            (ToolOwner::Jobs | ToolOwner::Agents | ToolOwner::McpResources, None) => {
                ExposureOrigin::Automatic
            }
            _ => ExposureOrigin::Owner,
        };
        Self {
            owner: route.owner,
            configured: route.configured,
            direct: route.direct,
            script: route.script,
            origin,
            permissions: None,
            permission_origins: None,
        }
    }
}

impl EffectiveToolRoute {
    fn bind_source(
        &mut self,
        default: Option<ResourcePermissionSet>,
        exact: Option<ResourcePermissionSet>,
    ) {
        let value = |mode| resolve_resource_permission(exact, default, mode);
        let origin = if exact.is_some() {
            PermissionOrigin::ExactTool
        } else if default.is_some() {
            PermissionOrigin::Source
        } else {
            PermissionOrigin::ModeDefault
        };
        self.bind(
            Some(ResourcePermissionSet {
                plan: value(ExecutionPermissionMode::Plan),
                automatic: value(ExecutionPermissionMode::Automatic),
                full_access: value(ExecutionPermissionMode::FullAccess),
            }),
            origin,
        );
    }

    pub(super) fn bind(&mut self, set: Option<ResourcePermissionSet>, origin: PermissionOrigin) {
        let origin = if set.is_some() {
            origin
        } else {
            PermissionOrigin::ModeDefault
        };
        self.permissions = Some(set.unwrap_or_default());
        self.permission_origins = Some(PermissionOrigins {
            plan: origin,
            automatic: origin,
            full_access: origin,
        });
    }
}

impl From<&ToolRouteProjection> for EffectiveToolRoutes {
    fn from(routes: &ToolRouteProjection) -> Self {
        Self {
            native: routes
                .native
                .iter()
                .map(|(name, route)| (name.clone(), route.into()))
                .collect(),
            registered: routes
                .registered
                .iter()
                .map(|(id, route)| (id.clone(), route.into()))
                .collect(),
            sources: routes
                .sources
                .iter()
                .map(|(id, source)| {
                    (
                        id.clone(),
                        EffectiveSourceRoutes {
                            exposure: source.exposure,
                            status: source.status,
                            script: source.script,
                            demand: source.demand,
                            tools: source
                                .tools
                                .iter()
                                .map(|(name, route)| (name.clone(), route.into()))
                                .collect(),
                            resources: (&source.resources).into(),
                            resource_tools: BTreeMap::new(),
                            binding: None,
                        },
                    )
                })
                .collect(),
        }
    }
}

impl EffectiveSourceRoutes {
    fn bind_tools(
        &mut self,
        default: Option<ResourcePermissionSet>,
        exact: impl Fn(&str) -> Option<ResourcePermissionSet>,
    ) {
        for (name, route) in &mut self.tools {
            route.bind_source(default, exact(name));
        }
    }

    pub(super) fn bind_mcp(
        &mut self,
        default: Option<ResourcePermissionSet>,
        exact: impl Fn(&str) -> Option<ResourcePermissionSet>,
    ) {
        self.bind_tools(default, &exact);
        self.resources.bind_source(default, None);
        self.resource_tools.clear();
        for name in crate::tools::mcp::RESOURCE_TOOL_NAMES {
            if let Some(set) = exact(name) {
                let mut route = self.resources.clone();
                route.bind_source(default, Some(set));
                self.resource_tools.insert(name.to_owned(), route);
            }
        }
    }
}

impl AgentInspection {
    pub(crate) fn bind_policies(
        &mut self,
        config: Option<&CurrentRuntimeConfig>,
        servers: &McpServerBindings,
        python: &ManagedPythonCatalog,
    ) {
        for (source, routes) in &mut self.routes.sources {
            match source {
                ToolSourceId::Mcp(id) => {
                    if let Some(server) = servers.get(id) {
                        routes.binding = server
                            .plugin
                            .as_ref()
                            .map(|plugin| plugin.provenance.clone());
                        routes.bind_mcp(server.permissions, |name| {
                            server.tool_permissions.get(name).copied()
                        });
                    } else if let Some(server) =
                        config.and_then(|config| config.mcp_servers.get(id))
                    {
                        routes.bind_mcp(server.permissions, |name| {
                            server.tools.get(name)?.permissions
                        });
                    }
                }
                ToolSourceId::ManagedPython(_) => {
                    if let Some(Ok(package)) = python.packages().get(source) {
                        routes.bind_tools(package.permissions(), |name| {
                            package.tool_permissions().get(name).copied()
                        });
                    }
                }
            }
        }
    }
}

impl CapabilityInspection {
    pub(crate) fn bind_policies(
        &mut self,
        config: &CurrentRuntimeConfig,
        servers: &McpServerBindings,
        python: &ManagedPythonCatalog,
    ) {
        for profile in self.main.iter_mut().chain(self.agents.values_mut()) {
            profile.bind_policies(Some(config), servers, python);
        }
    }

    pub(crate) fn bind_live_policies(
        &mut self,
        config: Option<&CurrentRuntimeConfig>,
        capability: &crate::capabilities::CapabilitySnapshot,
        python: &ManagedPythonCatalog,
    ) {
        for profile in self.main.iter_mut().chain(self.agents.values_mut()) {
            profile.bind_policies(config, capability.mcp_servers(), python);
        }
        let Some(main) = &mut self.main else { return };
        for registration in capability.available_tools().registrations() {
            let definition = &registration.definition;
            if let Some(route) = main.routes.registered.get_mut(&definition.id) {
                let origin = if route.owner == ToolOwner::Workflow {
                    PermissionOrigin::Workflow
                } else {
                    PermissionOrigin::Registration
                };
                route.bind(registration.resource_permissions, origin);
            } else if let Some(source) = definition.origin.source()
                && let Some(route) = main
                    .routes
                    .sources
                    .get_mut(&source)
                    .and_then(|routes| routes.tools.get_mut(definition.source_local_name()))
                && route.permissions.is_none()
            {
                // A child may only retain its exact executable registration.
                route.bind(
                    registration.resource_permissions,
                    PermissionOrigin::Registration,
                );
            }
        }
    }
}
