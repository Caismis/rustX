//! Whole-package bindings for User, Workspace and Session plugin authoring.
use super::configuration::{UserConfigManager, UserConfigSources};
use super::session_inputs::SessionPluginOverride;
use super::session_runtime_manager::LocalExecutionEndpoint;
use crate::plugins::{
    PLUGIN_COLLECTION, PluginBindingKey, PluginBoundary, PluginCacheKey, PluginCatalog,
    PluginCollection, PluginDescriptor, PluginDiagnostic, PluginDiagnosticCode, PluginProvenance,
    PluginRef, PluginRelease, PluginSourceScope,
};
use crate::runtime::permission::ResourcePermissionSet;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginRootPolicy {
    pub enabled: bool,
    pub code_mode: bool,
}

impl Default for PluginRootPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            code_mode: false,
        }
    }
}

pub type PluginPackageLayers = BTreeMap<PluginBindingKey, PluginPackageLayer>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginPackageLayer {
    /// Omitted for Workspace exclusions on an inherited User binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PluginRootPolicy>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub disabled_resources: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<PluginSourceSelector>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, PluginMcpPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginSourceSelector {
    pub scope: PluginSourceScope,
    pub binding: PluginBindingKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginMcpPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<ResourcePermissionSet>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools: BTreeMap<String, PluginToolPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginToolPolicy {
    pub permissions: ResourcePermissionSet,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginBindingScope {
    User,
    Workspace,
    Session,
}

#[derive(Debug, Clone)]
pub enum PluginCandidate {
    Authored {
        scope: PluginSourceScope,
        policy: PluginPackageLayer,
    },
    Session(SessionPluginOverride),
}

impl PluginCandidate {
    pub(crate) fn scope(&self) -> PluginBindingScope {
        match self {
            Self::Authored {
                scope: PluginSourceScope::User,
                ..
            } => PluginBindingScope::User,
            Self::Authored {
                scope: PluginSourceScope::Workspace,
                ..
            } => PluginBindingScope::Workspace,
            Self::Session(_) => PluginBindingScope::Session,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EffectivePlugin {
    pub root: PluginRootPolicy,
    pub provenance: PluginProvenance,
    pub disabled_resources: std::collections::BTreeSet<String>,
    pub cache_key: PluginCacheKey,
    pub descriptor: Arc<PluginDescriptor>,
    pub mcp: BTreeMap<String, PluginMcpPolicy>,
    pub(crate) retained: Option<Arc<super::session_runtime_manager::RetainedPlugin>>,
}

impl EffectivePlugin {
    pub(super) fn active_servers(&self) -> impl Iterator<Item = &crate::plugins::PluginMcp> {
        self.descriptor.servers.iter().filter(|server| {
            !self
                .disabled_resources
                .contains(&format!("mcp:{}", server.raw_server))
        })
    }
}

#[derive(Debug, Clone)]
pub enum PluginBindingState {
    Enabled(Box<EffectivePlugin>),
    Disabled,
    Invalid,
    Unavailable,
    Collision { winner: PluginProvenance },
}

#[derive(Debug, Clone)]
pub struct PluginBinding {
    pub candidate: PluginCandidate,
    pub shadowed: Vec<PluginCandidate>,
    pub state: PluginBindingState,
    pub diagnostics: Vec<PluginDiagnostic>,
}

#[derive(Debug, Clone, Default)]
pub struct PluginBindingSet {
    pub bindings: BTreeMap<PluginBindingKey, PluginBinding>,
}

impl PluginBindingSet {
    #[must_use]
    pub fn resolve(
        catalogs: &PluginCatalogs,
        user: &PluginPackageLayers,
        workspace: &PluginPackageLayers,
        session: Option<&BTreeMap<PluginBindingKey, SessionPluginOverride>>,
    ) -> Self {
        Self::resolve_candidates(catalogs, user, workspace, session, false)
    }

    pub(crate) fn resolve_for_binding(
        catalogs: &PluginCatalogs,
        user: &PluginPackageLayers,
        workspace: &PluginPackageLayers,
        session: Option<&BTreeMap<PluginBindingKey, SessionPluginOverride>>,
    ) -> Self {
        Self::resolve_candidates(catalogs, user, workspace, session, true)
    }

    fn resolve_candidates(
        catalogs: &PluginCatalogs,
        user: &PluginPackageLayers,
        workspace: &PluginPackageLayers,
        session: Option<&BTreeMap<PluginBindingKey, SessionPluginOverride>>,
        retained_pins: bool,
    ) -> Self {
        let mut candidates: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (scope, layer) in [
            (PluginSourceScope::User, user),
            (PluginSourceScope::Workspace, workspace),
        ] {
            for (binding, policy) in layer {
                if policy.enabled.is_none() {
                    continue;
                }
                candidates
                    .entry(binding.clone())
                    .or_default()
                    .push(PluginCandidate::Authored {
                        scope,
                        policy: policy.clone(),
                    });
            }
        }
        for (binding, value) in session.into_iter().flatten() {
            candidates
                .entry(binding.clone())
                .or_default()
                .push(PluginCandidate::Session(value.clone()));
        }
        let mut bindings: BTreeMap<_, _> = candidates
            .into_iter()
            .filter_map(|(binding, mut shadowed)| {
                let mut candidate = shadowed.pop()?;
                let exclusions = workspace
                    .get(&binding)
                    .filter(|layer| layer.enabled.is_none());
                // Only pause the winning inherited binding. A Session pin must
                // still match the untouched User policy in the lower layers.
                if exclusions.is_some_and(|layer| layer.disabled_resources.contains("package"))
                    && let PluginCandidate::Authored { policy, .. } = &mut candidate
                {
                    policy.enabled = Some(false);
                }
                let (state, diagnostics) = resolve_candidate(
                    catalogs,
                    &binding,
                    &candidate,
                    &shadowed,
                    exclusions,
                    retained_pins,
                );
                shadowed.reverse();
                Some((
                    binding,
                    PluginBinding {
                        candidate,
                        shadowed,
                        state,
                        diagnostics,
                    },
                ))
            })
            .collect();
        let mut claimed: BTreeMap<String, PluginProvenance> = BTreeMap::new();
        for scope in [
            PluginBindingScope::Session,
            PluginBindingScope::Workspace,
            PluginBindingScope::User,
        ] {
            for binding in bindings
                .values_mut()
                .filter(|binding| binding.candidate.scope() == scope)
            {
                let PluginBindingState::Enabled(plugin) = &binding.state else {
                    continue;
                };
                let name = &plugin.provenance.reference.name;
                if let Some(winner) = claimed.get(name) {
                    binding.state = PluginBindingState::Collision {
                        winner: winner.clone(),
                    };
                    binding.diagnostics.push(binding_diagnostic(
                        PluginDiagnosticCode::NamespaceCollision,
                        "A higher precedence binding owns this plugin namespace",
                    ));
                } else {
                    claimed.insert(name.clone(), plugin.provenance.clone());
                }
            }
        }
        Self { bindings }
    }

    pub fn enabled(&self) -> impl Iterator<Item = &EffectivePlugin> {
        self.bindings
            .values()
            .filter_map(|binding| match &binding.state {
                PluginBindingState::Enabled(plugin) => Some(plugin.as_ref()),
                _ => None,
            })
    }

    pub(crate) fn retain_packages(
        &mut self,
        catalogs: &mut PluginCatalogs,
        endpoint: &Arc<LocalExecutionEndpoint>,
        signal: &crate::runtime::CancellationSignal,
    ) -> std::io::Result<()> {
        use std::io;
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + Duration::from_secs(120);
        for binding in self.bindings.values_mut() {
            let PluginBindingState::Enabled(plugin) = &mut binding.state else {
                continue;
            };
            let reference = &plugin.provenance.reference;
            let catalog = match reference.source.scope {
                PluginSourceScope::User => &mut catalogs.user,
                PluginSourceScope::Workspace => catalogs
                    .workspace
                    .as_mut()
                    .ok_or(io::ErrorKind::NotConnected)?,
            };
            let live = catalog
                .installations
                .get(&reference.source.binding)
                .and_then(|entry| entry.reference.as_ref())
                .is_some_and(|observed| observed == reference);
            let source = live.then(|| catalog.collection.join(reference.source.binding.as_str()));
            match endpoint.retain_plugin(
                reference,
                &plugin.cache_key,
                source.as_deref(),
                signal,
                deadline,
            ) {
                Ok(retained) => {
                    plugin.descriptor = retained.descriptor.clone();
                    for diagnostic in &retained.descriptor.diagnostics {
                        if !binding.diagnostics.contains(diagnostic) {
                            binding.diagnostics.push(diagnostic.clone());
                        }
                    }
                    if live
                        && let Some(entry) =
                            catalog.installations.get_mut(&reference.source.binding)
                    {
                        entry.descriptor = Some(retained.descriptor.clone());
                        entry.diagnostics.clone_from(&binding.diagnostics);
                    }
                    plugin.retained = Some(retained);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::NotConnected
                    ) || error.get_ref().is_some_and(
                        <dyn std::error::Error + Send + Sync>::is::<
                            rustx_execution_server::WriteOutcomeUnknown,
                        >,
                    ) =>
                {
                    return Err(error);
                }
                Err(error) => {
                    binding.diagnostics.push(binding_diagnostic(
                        PluginDiagnosticCode::Unavailable,
                        &format!("Cannot retain plugin package on the Execution Client: {error}"),
                    ));
                    binding.state = PluginBindingState::Unavailable;
                }
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn same_capabilities(&self, other: &Self) -> bool {
        type Identity<'a> = (
            &'a PluginBindingKey,
            PluginRootPolicy,
            &'a PluginCacheKey,
            &'a BTreeMap<String, PluginMcpPolicy>,
            &'a std::collections::BTreeSet<String>,
            Option<uuid::Uuid>,
        );
        fn identity(plugin: &EffectivePlugin) -> Identity<'_> {
            (
                &plugin.provenance.binding,
                plugin.root,
                &plugin.cache_key,
                &plugin.mcp,
                &plugin.disabled_resources,
                plugin.retained.as_ref().map(|retained| retained.pair),
            )
        }
        self.enabled()
            .map(identity)
            .eq(other.enabled().map(identity))
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "resolves one winning binding and its source policy"
)]
fn resolve_candidate(
    catalogs: &PluginCatalogs,
    binding: &PluginBindingKey,
    candidate: &PluginCandidate,
    shadowed: &[PluginCandidate],
    exclusions: Option<&PluginPackageLayer>,
    retained_pins: bool,
) -> (PluginBindingState, Vec<PluginDiagnostic>) {
    let unavailable = |message| {
        (
            PluginBindingState::Unavailable,
            vec![binding_diagnostic(
                PluginDiagnosticCode::Unavailable,
                message,
            )],
        )
    };
    let (scope, slot, policy, selector, pin) = match candidate {
        PluginCandidate::Session(SessionPluginOverride::Disabled)
        | PluginCandidate::Authored {
            policy:
                PluginPackageLayer {
                    enabled: Some(false),
                    ..
                },
            ..
        } => {
            return (
                PluginBindingState::Disabled,
                vec![binding_diagnostic(
                    PluginDiagnosticCode::Disabled,
                    "Plugin is disabled at the winning scope",
                )],
            );
        }
        PluginCandidate::Authored { scope, policy } => {
            let selector = policy.reference.as_ref();
            if *scope == PluginSourceScope::User
                && selector.is_some_and(|selector| selector.scope == PluginSourceScope::Workspace)
            {
                return unavailable("A User binding cannot refer to a Workspace installation");
            }
            (
                selector.map_or(*scope, |selector| selector.scope),
                selector.map_or(binding, |selector| &selector.binding),
                Some(policy),
                selector,
                None,
            )
        }
        PluginCandidate::Session(SessionPluginOverride::Bind(pin)) => {
            (pin.source.scope, &pin.source.binding, None, None, Some(pin))
        }
    };
    let Some(installation) = catalogs
        .get(scope)
        .and_then(|catalog| catalog.installations.get(slot))
    else {
        return unavailable("The selected installation is unavailable at its owning scope");
    };
    let (Some(reference), Some(cache_key), Some(descriptor)) = (
        &installation.reference,
        &installation.cache_key,
        &installation.descriptor,
    ) else {
        let state = if installation
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == PluginDiagnosticCode::Unavailable)
        {
            PluginBindingState::Unavailable
        } else {
            PluginBindingState::Invalid
        };
        return (state, installation.diagnostics.clone());
    };
    let stale_pin = pin.filter(|pin| {
        pin.source != reference.source
            || pin.name != reference.name
            || pin.release != reference.release
    });
    if stale_pin.is_some_and(|pin| {
        !retained_pins
            || pin.source != reference.source
            || !matches!(pin.release, PluginRelease::Version(_))
    }) || selector.is_some_and(|selector| !matches_selector(selector, reference))
    {
        return unavailable(
            "The selected source authority or version no longer matches the installation",
        );
    }
    let (reference, cache_key) = if let Some(pin) = stale_pin {
        let Ok(refresh) = installation.refreshes.lookup(&pin.name, &pin.release) else {
            return unavailable("Cannot read plugin refresh history");
        };
        let reference = PluginRef {
            source: pin.source.clone(),
            name: pin.name.clone(),
            release: pin.release.clone(),
            refresh,
        };
        let cache_key = PluginCacheKey::for_binding(&reference, "");
        (reference, cache_key)
    } else {
        (reference.clone(), cache_key.clone())
    };
    let policy = policy.or_else(|| {
        shadowed.iter().rev().find_map(|lower| {
            let PluginCandidate::Authored { scope, policy } = lower else {
                return None;
            };
            let matches = policy.reference.as_ref().map_or(
                *scope == reference.source.scope && binding == &reference.source.binding,
                |selector| matches_selector(selector, &reference),
            );
            (policy.enabled == Some(true) && matches).then_some(policy)
        })
    });
    let mut disabled_resources = policy.map_or_default(|p| p.disabled_resources.clone());
    if let (Some(_), Some(layer)) = (policy, exclusions) {
        disabled_resources.extend(
            layer
                .disabled_resources
                .iter()
                .filter(|key| key.as_str() != "package")
                .cloned(),
        );
    }
    let mut root = exclusions
        .and_then(|layer| layer.root)
        .or_else(|| policy.and_then(|layer| layer.root))
        .unwrap_or_default();
    // A Session pin selects this installation without relaxing its call mode or component policy.
    if pin.is_some() {
        root.enabled = true;
    }
    let effective = EffectivePlugin {
        root,
        provenance: PluginProvenance {
            binding: binding.clone(),
            reference: reference.clone(),
        },
        cache_key,
        descriptor: Arc::clone(descriptor),
        mcp: policy.map_or_default(|p| p.mcp.clone()),
        disabled_resources,
        retained: None,
    };
    (
        PluginBindingState::Enabled(Box::new(effective)),
        installation.diagnostics.clone(),
    )
}

fn matches_selector(selector: &PluginSourceSelector, reference: &PluginRef) -> bool {
    selector.scope == reference.source.scope && selector.binding == reference.source.binding
        && selector.authority.as_ref().is_none_or(|authority| authority == &reference.source.authority)
        && selector.version.as_ref().is_none_or(|version| matches!(&reference.release, PluginRelease::Version(actual) if version == actual))
}

fn binding_diagnostic(code: PluginDiagnosticCode, message: &str) -> PluginDiagnostic {
    PluginDiagnostic::new(PluginBoundary::Binding, code, "", message)
}

#[derive(Debug, Clone)]
pub struct PluginCatalogs {
    pub user: PluginCatalog,
    pub workspace: Option<PluginCatalog>,
}

impl PluginCatalogs {
    #[must_use]
    pub fn get(&self, scope: PluginSourceScope) -> Option<&PluginCatalog> {
        match scope {
            PluginSourceScope::User => Some(&self.user),
            PluginSourceScope::Workspace => self.workspace.as_ref(),
        }
    }

    pub(crate) fn revisions(&self) -> BTreeMap<PathBuf, String> {
        std::iter::once(&self.user)
            .chain(&self.workspace)
            .map(|catalog| (catalog.collection.clone(), catalog.revision.clone()))
            .collect()
    }
}

impl UserConfigManager {
    pub(crate) fn capture_plugins(
        &self,
        workspace: Option<&Path>,
        endpoint: Option<&LocalExecutionEndpoint>,
        incarnation: Option<&str>,
    ) -> PluginCatalogs {
        self.capture_plugin_catalogs(workspace, endpoint, incarnation, endpoint.is_some())
    }

    pub(crate) fn inspect_plugin_catalogs(
        &self,
        workspace: Option<&Path>,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> PluginCatalogs {
        let incarnation = endpoint.map_or_else(
            || "authored".to_owned(),
            |endpoint| endpoint.plugin_pair_revision().to_string(),
        );
        self.capture_plugin_catalogs(workspace, endpoint, Some(&incarnation), false)
    }

    fn capture_plugin_catalogs(
        &self,
        workspace: Option<&Path>,
        endpoint: Option<&LocalExecutionEndpoint>,
        incarnation: Option<&str>,
        deferred: bool,
    ) -> PluginCatalogs {
        let home = &self.source_bindings().home_directory;
        let collection = |path, scope, endpoint| {
            let source = PluginCollection {
                path,
                scope,
                host_home: home,
                endpoint,
            };
            if deferred {
                self.plugin_index
                    .observe_binding(&source, incarnation, &self.resource_io)
            } else {
                self.plugin_index
                    .observe(&source, incarnation, &self.resource_io)
            }
        };
        let user = collection(
            user_plugin_root(self.source_bindings()),
            PluginSourceScope::User,
            None,
        );
        let workspace = workspace.map(|workspace| {
            collection(
                workspace_plugin_root(workspace),
                PluginSourceScope::Workspace,
                endpoint,
            )
        });
        PluginCatalogs { user, workspace }
    }
}

pub(crate) fn user_plugin_root(sources: &UserConfigSources) -> PathBuf {
    sources
        .home_directory
        .join("rustx/.agents")
        .join(PLUGIN_COLLECTION)
}

pub(crate) fn workspace_plugin_root(workspace: &Path) -> PathBuf {
    workspace.join(".agents").join(PLUGIN_COLLECTION)
}
