#[cfg(test)]
use super::ConfigurationHooks;
use super::semantics::{SemanticFailure, composition_semantics};
use super::{
    AdmittedSource, BTreeMap, Digest, IndependentPolicy, LaunchFailure, LayerCapture, ModelCatalog,
    Origin, OsStrExt, Path, PathBuf, ProspectiveSessionConfig, ResourceDefinition, ResourceFamily,
    RuntimeLayer, SessionConfigInput, SessionLocations, Sha256, SourceCapture, SourceReread,
    SourceScope, UserConfigManager, UserConfigSources, WorkspaceResourceAuthority,
    WorkspaceResourceIdentity, application, read_bounded, repair,
};
use crate::local_runtime::resource_directory::BoundDefinitions;
use crate::local_runtime::session_runtime_manager::{
    LocalExecutionEndpoint, WorkspaceDocumentSnapshot,
};

#[derive(Clone, Copy)]
enum ResourceSource<'a> {
    Authored,
    Bound(&'a std::sync::Arc<LocalExecutionEndpoint>),
}

#[derive(Default)]
struct RetainedResources<'a> {
    python: Option<crate::runtime::resources::ManagedPythonCatalog>,
    membership: Option<&'a ProspectiveSessionConfig>,
}

enum WorkspaceDocument<'a> {
    Authored(AdmittedSource),
    Bound {
        endpoint: &'a LocalExecutionEndpoint,
        path: PathBuf,
        captured: WorkspaceDocumentSnapshot,
        plugin_pair_revision: uuid::Uuid,
    },
}

struct ConfigurationDocuments<'a> {
    user: AdmittedSource,
    workspace: WorkspaceDocument<'a>,
    hooks: super::hook_sources::HookSources<'a>,
}

pub(in crate::local_runtime) fn canonical_settings_source(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("user settings source must be absolute".into());
    }
    let canonical = normalize_missing(path)?;
    if crate::local_runtime::settings::is_reserved_source(&canonical)
        .map_err(|error| format!("cannot check user settings source writer metadata: {error}"))?
    {
        return Err(format!(
            "user settings source `{}` uses a file name rustX reserves for writer metadata (`.rustx-locks`, `.rustx-stage-*`, including case variants and filesystem aliases of `.rustx-locks`); rename the file",
            canonical.display()
        ));
    }
    Ok(canonical)
}

impl UserConfigManager {
    /// Bind absolute user roots without reading configuration or credentials.
    /// # Errors
    /// Relative source paths are rejected rather than interpreted using process cwd.
    pub fn new(mut sources: UserConfigSources) -> Result<Self, String> {
        for path in [
            &sources.home_directory,
            &sources.config_path,
            &sources.runtime_root,
        ] {
            if !path.is_absolute() {
                return Err("user source bindings must be absolute".into());
            }
        }
        sources.home_directory = normalize_missing(&sources.home_directory)?;
        sources.config_path = canonical_settings_source(&sources.config_path)?;
        sources.runtime_root = normalize_missing(&sources.runtime_root)?;
        let explicit = Origin::Process {
            base: sources.home_directory.join("rustx"),
        };
        Ok(Self {
            sources,
            runtime_root_origin: explicit,
            resource_io: crate::runtime::CancellationSignal::new(),
            repairs: repair::RepairLedger::default(),
            plugin_index: std::sync::Arc::default(),
            workflow_cache: super::super::workflow_resources::WorkflowCache::default(),
            #[cfg(test)]
            test_hooks: ConfigurationHooks::default(),
        })
    }

    /// Bootstrap process bindings once using the canonical user document and
    /// optional host overrides. Supplied sources provide the default locations;
    /// no Session cwd participates in this operation.
    /// # Errors
    /// Rejects invalid user authoring and nonabsolute source bindings.
    pub fn bootstrap(
        sources: UserConfigSources,
        runtime_root: Option<PathBuf>,
    ) -> Result<Self, LaunchFailure> {
        let mut sources = sources;
        sources.config_path = canonical_settings_source(&sources.config_path)?;
        if let Some(root) = runtime_root {
            if !root.is_absolute() {
                return Err("runtime root must be absolute".into());
            }
            sources.runtime_root = normalize_missing(&root)?;
        }
        let manager = Self::new(sources)?;
        Ok(manager)
    }
    pub(crate) fn source_bindings(&self) -> &UserConfigSources {
        &self.sources
    }

    /// User-scoped product root, independent of any Session or process cwd.
    #[must_use]
    pub fn runtime_root(&self) -> &Path {
        &self.sources.runtime_root
    }

    /// Read process policy from the canonical user document only.
    /// # Errors
    /// Invalid user authoring or policy is rejected before traffic admission.
    pub fn app_server_policy(
        &self,
    ) -> Result<super::super::app_server_policy::AppServerPolicy, String> {
        let path = &self.sources.config_path;
        let bytes = reread(&admit_source(path)?).map_err(|error| error.to_string())?;
        let policy = layer_of(path, bytes.as_deref(), false)
            .map_err(|error| error.to_string())?
            .app_server
            .unwrap_or_default();
        policy.validate()?;
        Ok(policy)
    }

    /// Resolve only locations; no configuration, credentials, or runtime creation.
    /// # Errors
    /// Invalid explicit paths and Tool restrictions are rejected.
    pub fn resolve_locations(
        &self,
        request: &SessionConfigInput,
    ) -> Result<(SessionLocations, String), String> {
        if !request.cwd.is_absolute() {
            return Err("Session cwd must be absolute".into());
        }
        let workspace = canonical_directory(&request.cwd)?;
        let identity = workspace_identity(&workspace);
        let runtime_root = self.sources.runtime_root.clone();
        if normalize_missing(&runtime_root)? != runtime_root {
            return Err("bound runtime_root physical authority changed".into());
        }
        Ok((
            SessionLocations {
                workspace,
                runtime_root,
            },
            identity,
        ))
    }
}

#[allow(
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::unnecessary_debug_formatting
)]
impl UserConfigManager {
    pub(crate) fn capture_application(
        &self,
        request: &SessionConfigInput,
        credentials: Option<&crate::credentials::CredentialSnapshot>,
    ) -> Result<application::CapturedApplication, String> {
        self.capture_application_with_workspace(
            request,
            credentials,
            None,
            RetainedResources::default(),
            &mut application::BoundSourceReads::default(),
            || {},
        )
    }

    pub(in crate::local_runtime) fn capture_workspace_application(
        &self,
        request: &SessionConfigInput,
        workspace: &std::sync::Arc<LocalExecutionEndpoint>,
    ) -> Result<application::CapturedApplication, String> {
        self.capture_application_with_workspace(
            request,
            None,
            Some(workspace),
            RetainedResources::default(),
            &mut application::BoundSourceReads::default(),
            || {},
        )
    }

    // An approval receipt fences only rustx.toml. The confirming read also
    // exposes resource revisions and inspection, even before a watcher runs.
    pub(in crate::local_runtime) fn confirm_approval(
        &self,
        previous: &ProspectiveSessionConfig,
        endpoint: &std::sync::Arc<LocalExecutionEndpoint>,
        revision: &str,
    ) -> Option<application::CapturedApplication> {
        let revisions = &previous.source_revisions;
        let user = self.sources.home_directory.join("rustx/.agents");
        let actual = super::super::resource_directory::resource_revision(
            &user,
            SourceScope::User,
            &self.resource_io,
            Some(&mut super::super::resource_directory::WorkflowRevision::default()),
        );
        if !super::super::resource_directory::same_capture(revisions.get(&user)?, &actual)
            || BoundDefinitions::capture(endpoint)
                .ok()?
                .revisions()
                .any(|(root, current)| revisions.get(&root) != Some(&current))
        {
            return None;
        }
        let instructions = endpoint
            .workspace()
            .join(crate::runtime::resources::PROJECT_CONTEXT_FILENAME);
        let document = BoundInstructions::capture(
            endpoint,
            &instructions,
            &mut std::collections::BTreeSet::new(),
        )
        .ok()?;
        if document
            .as_ref()
            .map(|(bytes, _)| super::super::settings::revision(Some(bytes)))
            .as_ref()
            != revisions.get(&instructions)
            || super::super::managed_python_resources::discover_bound(endpoint, &self.resource_io)
                .ok()?
                != previous.managed_python
        {
            return None;
        }
        let mut skills =
            crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
                automatic: previous.skill_sources.clone(),
            })
            .with_cancellation(self.resource_io.clone())
            .discover_bound(endpoint)
            .ok()?;
        super::super::skill_management::apply_skill_pauses(
            self.runtime_root(),
            Some(endpoint.workspace()),
            Some(endpoint),
            &mut skills,
        );
        skills.admit_plugin_packages(plugin_skill_packages(
            &previous.plugin_catalogs,
            &previous.plugin_bindings,
        ));
        if skills.revision() != previous.skill_discovery.revision() {
            return None;
        }
        self.capture_approval(previous, endpoint, revision, revision)
    }

    pub(in crate::local_runtime) fn capture_approval(
        &self,
        previous: &ProspectiveSessionConfig,
        endpoint: &LocalExecutionEndpoint,
        before: &str,
        after: &str,
    ) -> Option<application::CapturedApplication> {
        let path = endpoint.workspace().join("rustx.toml");
        if previous.workflow_client != Some(endpoint.plugin_pair_revision())
            || previous.source_revisions.get(&path)? != before
        {
            return None;
        }
        let (layers, documents) = self
            .capture_layers(&previous.input, Some(endpoint), &mut BTreeMap::new())
            .ok()?;
        if layers.revisions.get(&path)? != after
            || layers.revisions.iter().any(|(file, revision)| {
                file != &path && previous.source_revisions.get(file) != Some(revision)
            })
        {
            return None;
        }
        // MCP documents are independent of rustx.toml and can change between
        // the approval write and the host's confirming read.
        let user_mcp = self.sources.home_directory.join("rustx/.agents/mcp.toml");
        let workspace_mcp = endpoint
            .workspace()
            .join(super::super::mcp_resources::WORKSPACE_DOCUMENT);
        for (document, bytes) in [
            (
                &user_mcp,
                super::super::settings::read_document(&user_mcp).ok()?,
            ),
            (&workspace_mcp, read_bound_mcp(endpoint).ok()?),
        ] {
            if previous.source_revisions.get(document)?
                != &super::super::settings::revision(bytes.as_deref())
            {
                return None;
            }
        }
        let config = layers.merged.clone().resolve().ok()?;
        if !config.hooks.is_empty() {
            return None;
        }
        self.verify_documents(&documents, &layers.revisions).ok()?;
        let mut provenance = layers.provenance;
        RuntimeLayer::record_default_origins(&config, &mut provenance);
        let mut context = previous.clone();
        context.source_revisions.insert(path, after.into());
        let revision = plugin_binding_revision(
            source_manifest_revision(&context.source_revisions),
            &context.plugin_bindings,
        );
        context
            .component_revisions
            .insert(application::ApplyUnit::ExecutionPolicy, revision.clone());
        std::sync::Arc::make_mut(&mut context.config).approval_mode = config.approval_mode;
        context.effective.approval_mode = layers.merged.approval_mode;
        context.provenance.insert(
            "approval_mode".into(),
            provenance.get("approval_mode")?.clone(),
        );
        Some(application::CapturedApplication {
            process: layers.merged.app_server.clone().unwrap_or_default(),
            policy: IndependentPolicy {
                config,
                effective: layers.merged,
                provenance,
                revision: revision.clone(),
            },
            revision,
            context: Ok(context),
        })
    }

    pub(crate) fn capture_session_application(
        &self,
        input: &SessionConfigInput,
        credentials: &crate::credentials::CredentialSnapshot,
        workspace: Option<&std::sync::Arc<LocalExecutionEndpoint>>,
    ) -> Result<application::CapturedApplication, String> {
        self.capture_session_application_with_python(
            input,
            credentials,
            workspace,
            None,
            &mut application::BoundSourceReads::default(),
        )
    }

    pub(crate) fn capture_session_application_with_python(
        &self,
        input: &SessionConfigInput,
        credentials: &crate::credentials::CredentialSnapshot,
        workspace: Option<&std::sync::Arc<LocalExecutionEndpoint>>,
        prefetched_python: Option<crate::runtime::resources::ManagedPythonCatalog>,
        observed: &mut application::BoundSourceReads,
    ) -> Result<application::CapturedApplication, String> {
        self.capture_session_resources(
            input,
            credentials,
            workspace,
            RetainedResources {
                python: prefetched_python,
                membership: None,
            },
            observed,
        )
    }

    pub(in crate::local_runtime) fn capture_session_membership(
        &self,
        input: &SessionConfigInput,
        credentials: &crate::credentials::CredentialSnapshot,
        workspace: &std::sync::Arc<LocalExecutionEndpoint>,
        previous: Option<&ProspectiveSessionConfig>,
        observed: &mut application::BoundSourceReads,
    ) -> Result<application::CapturedApplication, String> {
        self.capture_session_resources(
            input,
            credentials,
            Some(workspace),
            RetainedResources {
                python: None,
                membership: previous,
            },
            observed,
        )
    }

    fn capture_session_resources(
        &self,
        input: &SessionConfigInput,
        credentials: &crate::credentials::CredentialSnapshot,
        workspace: Option<&std::sync::Arc<LocalExecutionEndpoint>>,
        retained: RetainedResources<'_>,
        observed: &mut application::BoundSourceReads,
    ) -> Result<application::CapturedApplication, String> {
        let mut default = input.clone();
        default.model = None;
        let mut captured = self.capture_application_with_workspace(
            &default,
            Some(credentials),
            workspace,
            retained,
            observed,
            || {},
        )?;
        if let Ok(context) = &mut captured.context {
            context.input.model.clone_from(&input.model);
        }
        Ok(captured)
    }

    #[cfg(test)]
    pub(in crate::local_runtime) fn capture_application_at_boundary(
        &self,
        request: &SessionConfigInput,
        credentials: Option<&crate::credentials::CredentialSnapshot>,
        after_layers: impl FnOnce(),
    ) -> Result<application::CapturedApplication, String> {
        self.capture_application_with_workspace(
            request,
            credentials,
            None,
            RetainedResources::default(),
            &mut application::BoundSourceReads::default(),
            after_layers,
        )
    }

    fn capture_application_with_workspace(
        &self,
        request: &SessionConfigInput,
        credentials: Option<&crate::credentials::CredentialSnapshot>,
        workspace: Option<&std::sync::Arc<LocalExecutionEndpoint>>,
        retained: RetainedResources<'_>,
        observed: &mut application::BoundSourceReads,
        after_layers: impl FnOnce(),
    ) -> Result<application::CapturedApplication, String> {
        let (layers, documents) = self
            .capture_layers(
                request,
                workspace.map(std::sync::Arc::as_ref),
                &mut observed.documents,
            )
            .map_err(|error| error.to_string())?;
        after_layers();
        let policy = layers
            .merged
            .clone()
            .resolve()
            .map_err(|error| error.clone())?;
        policy.timeout_policy().map_err(|error| error.to_string())?;
        policy
            .tool_deadline_policy()
            .map_err(|error| error.to_string())?;
        let revisions = layers.revisions.clone();
        let mut policy_origins = layers.provenance.clone();
        RuntimeLayer::record_default_origins(&policy, &mut policy_origins);
        let policy_effective = layers.merged.clone();
        let process = layers.merged.app_server.clone().unwrap_or_default();
        process.validate()?;
        let previous = retained.membership.filter(|source| {
            source.locations == layers.locations
                && source.input.authoring == request.authoring
                && workspace.is_some_and(|endpoint| {
                    source.workflow_client == Some(endpoint.plugin_pair_revision())
                        && super::super::workflow_resources::selection_unchanged(
                            &source.workflows,
                            &policy.agent.workflows,
                            endpoint,
                            &self.sources.home_directory.join("rustx/.agents"),
                        )
                })
        });
        let context = self
            .resolve_captured_layers(
                layers,
                true,
                credentials,
                workspace,
                request.authoring.session_resources.as_ref(),
                previous,
            )
            .and_then(|capture| {
                capture
                    .config
                    .validate_resources()
                    .map_err(|e| e.to_string())?;
                Ok(capture)
            })
            .and_then(|capture| {
                self.resolve_resources(
                    request,
                    capture,
                    workspace.map_or(ResourceSource::Authored, ResourceSource::Bound),
                    RetainedResources {
                        python: retained.python,
                        membership: previous,
                    },
                    observed,
                )
            })
            .map_err(|error| error.diagnostic.reason);
        self.verify_documents(&documents, &revisions)
            .map_err(|error| error.to_string())?;
        let revision = context.as_ref().map_or_else(
            |_| source_manifest_revision(&revisions),
            |capture| capture.component_revisions[&application::ApplyUnit::Capabilities].clone(),
        );
        let policy = IndependentPolicy {
            config: policy,
            effective: policy_effective,
            provenance: policy_origins,
            revision: revision.clone(),
        };
        Ok(application::CapturedApplication {
            policy,
            process,
            revision,
            context,
        })
    }

    /// Resolve current canonical sources for exactly this Session context.
    /// No credentials or external preparation are acquired here.
    ///
    /// # Errors
    /// Rejects invalid paths, authoring, authority, and semantic configuration.
    pub fn resolve_session(
        &self,
        request: &SessionConfigInput,
    ) -> Result<ProspectiveSessionConfig, LaunchFailure> {
        let (layers, documents) = self.capture_layers(request, None, &mut BTreeMap::new())?;
        let resolved = self.resolve_model_candidate(request, layers)?;
        let resolved = Self::resolve_runtime_configuration(resolved)?;
        let prospective = self.resolve_resources(
            request,
            resolved,
            ResourceSource::Authored,
            RetainedResources::default(),
            &mut application::BoundSourceReads::default(),
        )?;
        self.verify_documents(&documents, &prospective.source_revisions)?;
        Ok(prospective)
    }

    fn resolve_model_candidate(
        &self,
        request: &SessionConfigInput,
        layers: LayerCapture,
    ) -> Result<SourceCapture, LaunchFailure> {
        let capture = self.resolve_captured_layers(
            layers,
            false,
            None,
            None,
            request.authoring.session_resources.as_ref(),
            None,
        )?;
        let config = &capture.config;
        let (primary, auxiliary) = crate::model::session::analyze_session_model_config(
            &capture.models,
            request
                .model
                .as_ref()
                .unwrap_or_else(|| config.initial_model()),
        )
        .map_err(|e| e.to_string())?;
        crate::context::policy::CompactionPolicy::for_invocations(&primary, &auxiliary)
            .map_err(|error| error.message)?;
        Ok(capture)
    }

    fn resolve_runtime_configuration(
        capture: SourceCapture,
    ) -> Result<SourceCapture, LaunchFailure> {
        capture.config.validate().map_err(|e| e.to_string())?;
        Ok(capture)
    }

    fn capture_layers<'a>(
        &self,
        request: &SessionConfigInput,
        endpoint: Option<&'a LocalExecutionEndpoint>,
        observed: &mut BTreeMap<PathBuf, String>,
    ) -> Result<(LayerCapture, ConfigurationDocuments<'a>), LaunchFailure> {
        request.authoring.validate_bounds()?;
        let host = &self.sources;
        let (locations, identity) = if let Some(endpoint) = endpoint {
            if request.cwd.as_os_str() != endpoint.workspace().as_os_str() {
                return Err(unavailable(
                    &request.cwd.join("rustx.toml"),
                    "Session configuration path differs from its execution binding".into(),
                ));
            }
            if normalize_missing(&host.runtime_root)? != host.runtime_root {
                return Err("bound runtime_root physical authority changed".into());
            }
            storage_disjoint(&host.runtime_root, endpoint.workspace())?;
            (
                SessionLocations {
                    workspace: endpoint.workspace().to_path_buf(),
                    runtime_root: host.runtime_root.clone(),
                },
                workspace_identity(endpoint.workspace()),
            )
        } else {
            self.resolve_locations(request)?
        };
        let user_path = host.config_path.clone();
        let project_path = locations.workspace.join("rustx.toml");
        let user_document = admit_source(&user_path)?;
        let workspace_document = match endpoint {
            None => WorkspaceDocument::Authored(admit_source(&project_path)?),
            Some(endpoint) => {
                let plugin_pair_revision = endpoint.plugin_pair_revision();
                let captured = read_bound_document(endpoint, &project_path, "rustx.toml")?;
                WorkspaceDocument::Bound {
                    endpoint,
                    path: project_path.clone(),
                    captured,
                    plugin_pair_revision,
                }
            }
        };

        let user_bytes = read_document(&user_document)?;
        let user_revision = super::super::settings::revision(user_bytes.as_deref());
        let authored;
        let project_bytes = match &workspace_document {
            WorkspaceDocument::Authored(source) => {
                authored = read_document(source)?;
                authored.as_deref()
            }
            WorkspaceDocument::Bound { captured, .. } => captured
                .document
                .as_ref()
                .map(|(bytes, _)| bytes.as_slice()),
        };
        for source in std::iter::once(&user_document).chain(match &workspace_document {
            WorkspaceDocument::Authored(source) => Some(source),
            WorkspaceDocument::Bound { .. } => None,
        }) {
            if source.redirected() {
                return Err(unavailable(
                    source.path(),
                    "its directory was replaced or redirected; rustX never follows it".into(),
                ));
            }
        }
        let workspace_revision = super::super::settings::revision(project_bytes);
        let mut revisions = BTreeMap::from([
            (user_path.clone(), user_revision),
            (project_path.clone(), workspace_revision),
        ]);
        observed.clone_from(&revisions);
        let user = layer_of(&user_path, user_bytes.as_deref(), false)?;
        let project = layer_of(&project_path, project_bytes, true)?;
        let hooks = super::hook_sources::HookSources::capture(
            &host.home_directory.join("rustx/.agents"),
            Some(&locations.workspace),
            endpoint,
        )?;
        revisions.extend(hooks.revisions());
        observed.clone_from(&revisions);

        storage_disjoint(&locations.runtime_root, &locations.workspace)?;

        let mut merged = RuntimeLayer {
            app_server: user.app_server.clone(),
            ..RuntimeLayer::default()
        };
        let mut provenance = BTreeMap::new();
        let scoped_plugins =
            [&user, &project].map(|layer| layer.plugin_packages.clone().unwrap_or_default());
        let scoped_workflows = [&user, &project].map(|layer| {
            layer
                .agent
                .as_ref()
                .and_then(|agent| agent.workflows.clone())
                .unwrap_or_default()
        });
        for (layer, origin) in [
            (
                user,
                Origin::User {
                    document: user_path.clone(),
                    base: user_path.parent().expect("parent").into(),
                },
            ),
            (
                project,
                Origin::Workspace {
                    document: project_path.clone(),
                    base: project_path.parent().expect("parent").into(),
                },
            ),
        ] {
            hooks.overlay_scope(layer, &origin, &mut merged, &mut provenance)?;
        }
        if let Some(config) = &request.authoring.session_config {
            let bytes = config.0.as_bytes();
            let document = PathBuf::from(super::super::session_inputs::CONFIG_DOCUMENT);
            let revision = super::super::settings::revision(Some(bytes));
            observed.insert(document.clone(), revision.clone());
            let layer = parse_layer(&document, bytes, true)?;
            if layer.hooks.is_some() || layer.phase_budget_seconds.is_some() {
                return Err(LaunchFailure::at(
                    Some(document),
                    "hooks",
                    "Session overrides cannot author hooks or hook budgets",
                    "use User or Workspace rustx.toml",
                    "hook policy has User and Workspace source identities".into(),
                ));
            }
            if layer.plugin_packages.is_some() {
                return Err(LaunchFailure::at(
                    Some(document),
                    "plugin_packages",
                    "Session TOML cannot author plugin package bindings",
                    "use SessionResources.plugins",
                    "plugin package choices use Session resource overrides".into(),
                ));
            }
            revisions.insert(document.clone(), revision);
            let origin = Origin::Session {
                document,
                base: locations.workspace.clone(),
            };
            merged.overlay(layer, &origin, &mut provenance);
        }
        if let Some(rules) = &mut merged.hooks {
            for rule in rules {
                if rule.document_revision.is_none() {
                    rule.document_revision = rule
                        .document
                        .as_ref()
                        .and_then(|path| revisions.get(path))
                        .cloned();
                }
            }
        }
        let incarnation = match &workspace_document {
            WorkspaceDocument::Authored(_) => "authored".to_owned(),
            WorkspaceDocument::Bound {
                plugin_pair_revision,
                ..
            } => plugin_pair_revision.to_string(),
        };
        let plugin_catalogs =
            self.capture_plugins(Some(&locations.workspace), endpoint, Some(&incarnation));
        revisions.extend(plugin_catalogs.revisions());
        observed.clone_from(&revisions);
        Ok((
            LayerCapture {
                revisions,
                locations,
                identity,
                merged,
                provenance,
                scoped_workflows,
                scoped_plugins,
                plugin_catalogs,
            },
            ConfigurationDocuments {
                user: user_document,
                workspace: workspace_document,
                hooks,
            },
        ))
    }

    #[cfg_attr(
        not(test),
        allow(
            clippy::unused_self,
            reason = "the manager reaches its test hook at the verification boundary"
        )
    )]
    fn verify_documents(
        &self,
        documents: &ConfigurationDocuments<'_>,
        revisions: &BTreeMap<PathBuf, String>,
    ) -> Result<(), LaunchFailure> {
        #[cfg(test)]
        self.test_hooks.reach("before_capture_verification");
        let verify = |source: &AdmittedSource| {
            let actual = super::super::settings::revision(reread(source)?.as_deref());
            if revisions.get(source.path()) != Some(&actual) {
                return Err("configuration changed during capture; rescan to retry".into());
            }
            Ok::<(), LaunchFailure>(())
        };
        match &documents.workspace {
            WorkspaceDocument::Authored(source) => verify(source),
            WorkspaceDocument::Bound {
                endpoint,
                path,
                captured,
                ..
            } => {
                let verified = read_bound_document(endpoint, path, "rustx.toml")?;
                #[cfg(test)]
                if self
                    .test_hooks
                    .fault("bound_workspace_verification_unavailable")
                {
                    return Err(unavailable(
                        path,
                        "Execution Client: physical operation unavailable".into(),
                    ));
                }
                if &verified == captured {
                    Ok(())
                } else {
                    Err("Workspace configuration changed during capture; rescan to retry".into())
                }
            }
        }?;
        verify(&documents.user)?;
        documents.hooks.verify()?;
        let (workspace_document, endpoint) = match &documents.workspace {
            WorkspaceDocument::Authored(source) => (source.path(), None),
            WorkspaceDocument::Bound { endpoint, path, .. } => (path.as_path(), Some(*endpoint)),
        };
        let checked_plugins = self.capture_plugins(workspace_document.parent(), endpoint, None);
        if checked_plugins
            .revisions()
            .iter()
            .any(|(path, checked)| revisions.get(path) != Some(checked))
        {
            return Err("plugin collection changed during capture; rescan to retry".into());
        }
        if let WorkspaceDocument::Bound {
            endpoint,
            plugin_pair_revision,
            ..
        } = documents.workspace
            && (!checked_plugins.user.installations.is_empty()
                || checked_plugins
                    .workspace
                    .is_some_and(|catalog| !catalog.installations.is_empty()))
            && endpoint.plugin_pair_revision() != plugin_pair_revision
        {
            return Err("plugin execution Client changed during capture; rescan to retry".into());
        }
        Ok(())
    }

    fn resolve_captured_layers(
        &self,
        capture: LayerCapture,
        allow_unselected: bool,
        credentials: Option<&crate::credentials::CredentialSnapshot>,
        workspace_endpoint: Option<&std::sync::Arc<LocalExecutionEndpoint>>,
        session_resources: Option<&super::super::session_inputs::SessionResources>,
        previous: Option<&ProspectiveSessionConfig>,
    ) -> Result<SourceCapture, LaunchFailure> {
        let LayerCapture {
            mut revisions,
            locations,
            identity,
            merged,
            mut provenance,
            scoped_workflows,
            scoped_plugins: [user_plugins, workspace_plugins],
            mut plugin_catalogs,
        } = capture;
        let resolve = if workspace_endpoint.is_some() {
            super::super::plugin_resources::PluginBindingSet::resolve_for_binding
        } else {
            super::super::plugin_resources::PluginBindingSet::resolve
        };
        let mut plugin_bindings = resolve(
            &plugin_catalogs,
            &user_plugins,
            &workspace_plugins,
            session_resources.map(|resources| &resources.plugins),
        );
        if let Some(endpoint) = workspace_endpoint {
            plugin_bindings
                .retain_packages(&mut plugin_catalogs, endpoint, &self.resource_io)
                .map_err(|error| LaunchFailure::from(error.to_string()))?;
        }
        let workspace_endpoint = workspace_endpoint.map(std::sync::Arc::as_ref);
        let mut user_workflow_revision =
            previous.map_or_else(Default::default, |source| source.user_workflow_revision);
        for (root, scope) in [(
            self.sources.home_directory.join("rustx/.agents"),
            SourceScope::User,
        )]
        .into_iter()
        .chain(
            workspace_endpoint
                .is_none()
                .then(|| (locations.workspace.join(".agents"), SourceScope::Workspace)),
        ) {
            let revision = super::super::resource_directory::resource_revision(
                &root,
                scope,
                &self.resource_io,
                workspace_endpoint.map(|_| &mut user_workflow_revision),
            );
            revisions.insert(root, revision);
        }
        let user_path = self.sources.config_path.clone();
        let catalog = if allow_unselected {
            super::semantics::available_catalog(&merged, |name| {
                matches!(
                    provenance.get(&format!("models.{name}")),
                    Some(Origin::Workspace { .. })
                )
            })
        } else {
            super::semantics::authored_catalog(&merged)
        };
        let model_result = ModelCatalog::from_authoring(catalog);
        let owner = |failure: &SemanticFailure| {
            if failure.field == "app_server" {
                Some(user_path.clone())
            } else {
                failure.owner(&provenance)
            }
        };
        let model_failure = |e: crate::model::catalog::ModelCatalogError| {
            LaunchFailure::at(
                owner(&SemanticFailure::catalog(&e)),
                "models",
                "invalid model catalog semantics",
                "define Providers and Models in rustx.toml",
                e.to_string(),
            )
        };
        if !allow_unselected
            && merged
                .agent
                .as_ref()
                .and_then(|agent| agent.model.as_ref())
                .is_none_or(|model| model.model.is_none())
        {
            composition_semantics(&merged).map_err(|failure| {
                let document = owner(&failure);
                failure.launch(document)
            })?;
            let mut error = LaunchFailure::at(
                Some(user_path.clone()),
                "agent.model.model",
                "no unambiguous default model selected",
                "set agent.model.model in User or Workspace rustx.toml",
                "no unambiguous default model selected".into(),
            );
            error.incomplete = true;
            error.partial = Some(Box::new(super::super::diagnostics::PartialProjection::new(
                &locations,
                serde_json::to_value(&merged).map_err(|e| e.to_string())?,
            )));
            return Err(error);
        }
        let models = model_result.map_err(model_failure)?;
        if !allow_unselected && models.model_refs().next().is_none() {
            return Err(model_failure(
                crate::model::catalog::ModelCatalogError::EmptyCatalog,
            ));
        }
        let effective = merged.clone();
        let mut config = merged.resolve()?;
        config.root_plugins = plugin_bindings
            .enabled()
            .map(|package| (package.provenance.binding.to_string(), package.root))
            .collect();
        plugin_bindings.mount_hooks(&plugin_catalogs, &mut config.hooks)?;
        for rule in &mut config.hooks {
            if rule.document_revision.is_none() {
                rule.document_revision = rule
                    .document
                    .as_ref()
                    .and_then(|path| revisions.get(path))
                    .cloned();
            }
        }
        config.hook_workspace = Some(locations.workspace.clone());
        if allow_unselected
            && config.agent.model.as_ref().is_none_or(|selection| {
                !models
                    .selectable_model_refs()
                    .any(|reference| reference == &selection.model)
            })
        {
            let resolved = credentials
                .map(|credentials| models.resolve(credentials))
                .transpose()
                .map_err(model_failure)?;
            let replacement = models
                .selectable_model_refs()
                .cloned()
                .map(crate::model::session::SessionModelConfig::of)
                .find(|selection| {
                    resolved.as_ref().is_none_or(|catalog| {
                        catalog
                            .binding(&selection.model)
                            .is_ok_and(|(provider, _)| provider.credential().is_ok())
                    }) && crate::model::session::analyze_session_model_config(&models, selection)
                        .is_ok_and(|(primary, auxiliary)| {
                            crate::context::policy::CompactionPolicy::for_invocations(
                                &primary, &auxiliary,
                            )
                            .is_ok()
                        })
                });
            config.agent.model = replacement
                .map(|selection| {
                    let mut authored = effective
                        .agent
                        .as_ref()
                        .and_then(|agent| agent.model.clone())
                        .unwrap_or_default();
                    authored.model = Some(selection.model);
                    authored.profile = None;
                    authored.request_params = None;
                    authored.max_output_tokens = None;
                    authored.resolve()
                })
                .transpose()?;
        }
        let mut mcp = super::super::mcp_resources::load_with_workspace(
            Some(&self.sources.home_directory.join("rustx/.agents")),
            Some(&locations.workspace),
            |path| match workspace_endpoint {
                Some(endpoint) => read_bound_mcp(endpoint).map_err(|error| {
                    crate::runtime_client::types::RuntimeClientError::InvalidRequest {
                        message: error.to_string(),
                    }
                }),
                None => super::super::settings::read_document(path),
            },
        );
        if let Some(resources) = session_resources {
            mcp.apply_session(resources, &locations.workspace)
                .map_err(LaunchFailure::resource)?;
        }
        let mut diagnostics: Vec<_> = mcp
            .invalid_scopes
            .iter()
            .map(|error| {
                crate::runtime::capability_inspection::ResourceDiagnostic::collection(
                    crate::runtime::capability_inspection::ResourceFamily::Mcp,
                    error,
                )
            })
            .collect();
        let mut definitions: Vec<_> = mcp
            .locations
            .iter()
            .map(
                |(id, location)| crate::runtime::capability_inspection::ResourceDefinition {
                    plugin: None,
                    family: crate::runtime::capability_inspection::ResourceFamily::Mcp,
                    name: id.to_string(),
                    location: location.clone(),
                    valid: mcp.definitions.get(id).is_some_and(Result::is_ok),
                },
            )
            .collect();
        let (plugin_mcp_servers, plugin_diagnostics) =
            super::super::composition::capture_plugin_mcp_bindings(&plugin_bindings, |id| {
                config.mcp_servers.contains_key(id) || mcp.definitions.contains_key(id)
            });
        diagnostics.extend(plugin_diagnostics);
        definitions.extend(
            super::super::plugin_management::mcp_definitions(&plugin_catalogs, &plugin_bindings)
                .filter(|definition| {
                    plugin_mcp_servers
                        .keys()
                        .any(|id| id.as_str() == definition.name)
                }),
        );
        config.agent.tools.sources.retain(|source, policy| {
            let crate::capabilities::ToolSourceId::Mcp(id) = source else {
                return true;
            };
            !policy.is_enabled()
                || !crate::tools::mcp::names::is_plugin_registration(id)
                || plugin_mcp_servers.contains_key(id)
                || config.mcp_servers.contains_key(id)
                || mcp.definitions.contains_key(id)
        });
        for source in config.agent.tools.sources.keys() {
            if let crate::capabilities::ToolSourceId::Mcp(id) = source
                && config.agent.tools.demand(source)
                    != crate::capabilities::selection::SourceDemand::None
                && !plugin_mcp_servers.contains_key(id)
                && !mcp.definitions.contains_key(id)
                && let Some(error) = mcp.invalid_scopes.last()
            {
                return Err(LaunchFailure::resource(error.clone()));
            }
        }
        revisions.extend(mcp.revisions);
        for (id, definition) in mcp.definitions {
            match definition {
                Ok(definition) => {
                    let mut definition = definition.resolve();
                    definition.oauth_home = Some(self.sources.home_directory.clone());
                    if matches!(
                        mcp.origins.get(&id),
                        Some(Origin::Workspace { .. } | Origin::Session { .. })
                    ) {
                        definition.client_owned = true;
                        definition.workspace_source =
                            matches!(mcp.origins.get(&id), Some(Origin::Workspace { .. }));
                    }
                    config.mcp_servers.insert(id.clone(), definition);
                }
                Err(error) => {
                    diagnostics.push(
                        crate::runtime::capability_inspection::ResourceDiagnostic::resource(
                            crate::runtime::capability_inspection::ResourceFamily::Mcp,
                            &id,
                            &error,
                        ),
                    );
                    if config
                        .agent
                        .tools
                        .demand(&crate::capabilities::ToolSourceId::Mcp(id.clone()))
                        != crate::capabilities::selection::SourceDemand::None
                    {
                        return Err(LaunchFailure::resource(error));
                    }
                }
            }
        }
        for (id, origin) in mcp.origins {
            provenance.insert(format!("mcp_servers.{id}"), origin);
        }

        RuntimeLayer::record_default_origins(&config, &mut provenance);
        provenance.insert("runtime_root".into(), self.runtime_root_origin.clone());
        Ok(SourceCapture {
            user_workflow_revision,
            definitions,
            diagnostics,
            revisions,
            effective,
            locations,
            identity,
            config,
            models,
            provenance,
            scoped_workflows,
            plugin_catalogs,
            plugin_bindings,
            plugin_mcp_servers,
        })
    }

    fn resolve_resources(
        &self,
        request: &SessionConfigInput,
        resolved: SourceCapture,
        resource_source: ResourceSource<'_>,
        retained: RetainedResources<'_>,
        observed: &mut application::BoundSourceReads,
    ) -> Result<ProspectiveSessionConfig, LaunchFailure> {
        crate::package_io::check_cancelled(&self.resource_io)
            .map_err(|error| LaunchFailure::from(error.to_string()))?;
        let SourceCapture {
            user_workflow_revision,
            definitions: mut resource_definitions,
            mut diagnostics,
            mut revisions,
            effective,
            locations,
            identity,
            mut config,
            models,
            provenance,
            scoped_workflows,
            plugin_catalogs,
            plugin_bindings,
            plugin_mcp_servers,
        } = resolved;
        let host = &self.sources;
        let (workspace_endpoint, authored_identity) = match resource_source {
            ResourceSource::Authored => (
                None,
                Some(authored_workspace_identity(&locations.workspace)?),
            ),
            ResourceSource::Bound(endpoint) => (Some(endpoint), None),
        };
        let workflow_client = workspace_endpoint.map(|endpoint| endpoint.plugin_pair_revision());
        let authored_workspace = authored_identity.map(|_| locations.workspace.as_path());
        let bound_definitions = workspace_endpoint
            .map(|endpoint| {
                if retained.membership.is_some() {
                    BoundDefinitions::capture_agents(endpoint)
                } else {
                    BoundDefinitions::capture(endpoint)
                }
            })
            .transpose()
            .map_err(LaunchFailure::resource)?;
        let definitions_workspace =
            workspace_endpoint.map_or(authored_workspace, |_| Some(locations.workspace.as_path()));
        let user_resource_root = normalize_missing(&host.home_directory.join("rustx/.agents"))?;
        let agent_root = normalize_missing(&user_resource_root.join("agents"))?;
        let read_authored_instructions = || {
            let workspace = if workspace_endpoint.is_some() {
                None
            } else {
                authored_workspace
            };
            crate::runtime::load_project_context_files(workspace, &user_resource_root)
                .map_err(LaunchFailure::resource)
        };
        let mut project_context_files = read_authored_instructions()?;
        let bound_instructions = workspace_endpoint
            .map(|endpoint| BoundInstructions::read(endpoint, &locations.workspace, observed))
            .transpose()?;
        let session_resources = request.authoring.session_resources.as_ref();
        let selected = config.agent.workflows.clone();
        let mut workflows = if let Some(previous) = retained.membership {
            let root = locations.workspace.join(".agents/workflows");
            revisions.insert(
                root.clone(),
                previous
                    .source_revisions
                    .get(&root)
                    .ok_or("missing Workspace Workflow revision")?
                    .clone(),
            );
            previous.workflows.as_ref().clone()
        } else {
            self.workflow_cache
                .load(
                    definitions_workspace,
                    &host.home_directory.join("rustx/.agents"),
                    bound_definitions.as_ref(),
                )
                .map_err(LaunchFailure::resource)?
        };
        if let Some(resources) = session_resources {
            if retained.membership.is_none() {
                workflows = super::super::workflow_resources::apply_session(workflows, resources)
                    .map_err(LaunchFailure::resource)?;
            }
            let bytes = serde_json::to_vec(resources).map_err(|error| error.to_string())?;
            revisions.insert(
                super::super::session_inputs::RESOURCES_DOCUMENT.into(),
                super::super::settings::revision(Some(&bytes)),
            );
        }
        workflows.clear_plugins();
        let session_workflows = matches!(
            provenance.get("agent.workflows"),
            Some(Origin::Session { .. })
        )
        .then(|| config.agent.workflows.clone());
        if let Some(selection) = &session_workflows {
            workflows.authorize_session_definitions(selection);
        }
        config.agent.workflows.retain(|id| {
            workflows.enabled_by_owning_scope(
                id,
                &scoped_workflows[0],
                &scoped_workflows[1],
                session_workflows.as_deref(),
            )
        });
        plugin_bindings.mount_workflows(&plugin_catalogs, &mut config, &mut workflows)?;
        let skill_workspace =
            workspace_endpoint.map_or(authored_workspace, |_| Some(locations.workspace.as_path()));
        let skill_sources = skill_workspace.map_or_else(
            || {
                vec![crate::skills::AutomaticSkillRoot::user(
                    &host.home_directory,
                )]
            },
            |root| crate::skills::automatic_skill_roots(Some(&host.home_directory), root),
        );
        let discovery =
            crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
                automatic: skill_sources.clone(),
            })
            .with_cancellation(self.resource_io.clone());
        let skill_error = |error: std::io::Error| {
            let limit = crate::skills::package::SkillColdCopyLimit::in_error(&error);
            let reason = limit.map_or_else(
                || "Workspace Skill discovery is unavailable from the Execution Client".to_owned(),
                ToString::to_string,
            );
            let hint = limit.map_or("check the bound Workspace and Skill collection", |limit| {
                limit.correction()
            });
            let source = limit.map_or_else(
                || crate::skills::AutomaticSkillRoot::workspace(&locations.workspace).root,
                |limit| limit.marker().to_owned(),
            );
            LaunchFailure::at(Some(source), "skills", &reason, hint, error.to_string())
        };
        let (mut skill_discovery, captured_skills) = if let Some(endpoint) = workspace_endpoint {
            discovery
                .discover_bound_observed(endpoint, &mut observed.skills)
                .map_err(skill_error)?
        } else {
            let outcome = discovery.discover();
            (outcome.clone(), outcome)
        };
        let apply_decisions = |skills: &mut crate::skills::SkillDiscoveryOutcome| {
            super::super::skill_management::apply_skill_pauses(
                &host.runtime_root,
                skill_workspace,
                workspace_endpoint.map(AsRef::as_ref),
                skills,
            )
        };
        let decisions = apply_decisions(&mut skill_discovery);
        skill_discovery
            .admit_plugin_packages(plugin_skill_packages(&plugin_catalogs, &plugin_bindings));
        let skills = crate::skills::SkillSnapshot::from_discovery(skill_discovery.clone());
        let context = super::super::agent_resources::selection::ResourceContext {
            config: &config,
            skills: &skills,
            plugin_servers: &plugin_mcp_servers,
        };
        let agents = super::super::agent_resources::load_scoped(
            definitions_workspace,
            &agent_root,
            bound_definitions.as_ref(),
            Some(&context),
        )
        .map_err(LaunchFailure::resource)?;
        let (mut subagents, role_sources) = match session_resources {
            Some(resources) => {
                super::super::agent_resources::apply_session(agents, resources, &context)
                    .map_err(LaunchFailure::resource)?
            }
            None => agents,
        };
        let plugin_agents = plugin_bindings.mount_agents(
            &plugin_catalogs,
            &context,
            &mut subagents,
            &mut resource_definitions,
        )?;
        config.agent.agents.extend(plugin_agents);
        super::super::agent_resources::selection::apply_root_policy(
            &mut config,
            &skills,
            &plugin_mcp_servers,
            &subagents,
        );
        revisions.extend(
            role_sources
                .values()
                .map(|source| (source.selected.clone(), source.revision.clone())),
        );
        for source in role_sources.values() {
            if let (Some(path), Some(revision)) = (&source.overridden, &source.overridden_revision)
            {
                revisions.insert(path.clone(), revision.clone());
            }
        }
        let root_agent_grants = config.agent.agents.clone();
        diagnostics.extend(super::prospective::omit_agents_without_models(
            &mut config,
            &subagents,
            &models,
        ));
        let python_user = host.home_directory.join("rustx/.agents");
        let managed_python = if let Some(catalog) = retained.python {
            catalog
        } else if let Some(endpoint) = workspace_endpoint {
            super::super::managed_python_resources::discover_bound(endpoint, &self.resource_io)
                .map_err(LaunchFailure::resource)?
        } else {
            super::super::managed_python_resources::discover_controlled(
                authored_workspace,
                &python_user,
                &self.resource_io,
            )
            .map_err(LaunchFailure::resource)?
        };
        if workspace_endpoint.is_some() {
            let mut manifest = Sha256::new();
            for (source, outcome) in managed_python.packages() {
                manifest.update(source.to_string().as_bytes());
                if let Ok(package) = outcome {
                    manifest.update(package.source_digest().as_bytes());
                    manifest.update(
                        serde_json::to_vec(&(
                            package.permissions(),
                            package.tool_permissions(),
                            &package.watch_directories,
                        ))
                        .map_err(|error| error.to_string())?,
                    );
                }
            }
            let revision = format!("sha256:{:x}", manifest.finalize());
            observed.python_manifest = Some(revision.clone());
            revisions.insert(locations.workspace.join(".agents/tools"), revision);
        }
        let MetadataAdmission {
            definitions,
            catalog: available_catalog,
            availability,
            native_leaves,
        } = MetadataAdmission::compose(
            &config,
            &subagents,
            &workflows,
            &managed_python,
            &plugin_mcp_servers,
        );
        workflows.admit_metadata(
            &available_catalog,
            &availability,
            &skills,
            &subagents,
            &native_leaves,
        );
        let policy = crate::capabilities::AgentActivation {
            profile: config.agent.clone(),
            running_jobs: false,
            running_delegates: false,
            admitted_agents: subagents.names().into_iter().cloned().collect(),
            admitted_workflows: workflows.enabled_exposures(),
            delegated_skills: super::super::composition::delegated_skill_selections(
                &config, &subagents, &workflows,
            ),
        };
        let main = crate::capabilities::inspect_profile(
            &definitions.iter().collect::<Vec<_>>(),
            &policy,
            &skills,
            &availability,
        )?;
        config
            .agent
            .agents
            .retain(|name| policy.admitted_agents.contains(name));
        let admitted_workflows = workflows.enabled_exposures();
        let authority = crate::runtime::agent_profile::AgentProfileAuthority {
            tools: &available_catalog,
            availability: &availability,
            skills: &skills,
            workflows: &admitted_workflows,
            scope: crate::runtime::agent_profile::AgentScope::OneShotChild,
        };
        let profiles: BTreeMap<_, _> = subagents
            .definitions()
            .map(|definition| {
                (
                    definition.name().clone(),
                    crate::runtime::agent_profile::resolve_agent_profile(
                        definition.profile(),
                        &authority,
                    ),
                )
            })
            .collect();
        let mut inspection = crate::runtime::capability_inspection::CapabilityInspection::collect(
            Some(&main),
            profiles.iter().map(|(name, profile)| {
                (
                    name,
                    profile,
                    subagents
                        .get(name)
                        .expect("resolved definition")
                        .instructions_source(),
                )
            }),
            &workflows,
            &availability,
            &skills,
        );
        resource_definitions.extend(
            role_sources
                .iter()
                .map(|(name, source)| ResourceDefinition {
                    plugin: None,
                    family: ResourceFamily::Agent,
                    name: name.to_string(),
                    location: crate::runtime::resources::ResourceLocation {
                        scope: match source.layer {
                            "workspace" => SourceScope::Workspace,
                            "session" => SourceScope::Session,
                            _ => SourceScope::User,
                        },
                        path: source.selected.clone(),
                        shadowed: source.overridden.clone(),
                    },
                    valid: !subagents.invalid().contains_key(name),
                }),
        );
        resource_definitions.extend(managed_python.locations.iter().map(|(id, location)| {
            ResourceDefinition {
                plugin: None,
                family: ResourceFamily::ManagedPython,
                name: id.managed_python().expect("Python catalog identity").into(),
                location: location.clone(),
                valid: managed_python.packages().get(id).is_some_and(Result::is_ok),
            }
        }));
        resource_definitions.extend(
            skills
                .provenance()
                .iter()
                .map(|skill| (skill, true))
                .chain(skill_discovery.invalid.iter().map(|skill| (skill, false)))
                .map(|(skill, valid)| ResourceDefinition {
                    plugin: skill.plugin.clone(),
                    family: ResourceFamily::Skill,
                    name: skill.name.clone(),
                    location: crate::runtime::resources::ResourceLocation {
                        scope: match skill.source {
                            crate::skills::SkillSource::User => SourceScope::User,
                            crate::skills::SkillSource::Workspace => SourceScope::Workspace,
                        },
                        path: skill.location.clone().into(),
                        shadowed: skill
                            .shadowed
                            .first()
                            .map(|lower| lower.location.clone().into()),
                    },
                    valid,
                }),
        );
        inspection.definitions.extend(resource_definitions);
        inspection.bind_policies(&config, &plugin_mcp_servers, &managed_python);
        inspection
            .definitions
            .sort_by(|a, b| (&a.family, &a.name).cmp(&(&b.family, &b.name)));
        {
            use crate::runtime::capability_inspection::ResourceDiagnostic;
            diagnostics.extend(
                ResourceDiagnostic::of_agents(&subagents)
                    .chain(ResourceDiagnostic::of_workflows(&workflows))
                    .chain(ResourceDiagnostic::of_managed_python(&managed_python)),
            );
        }
        #[cfg(test)]
        self.test_hooks.reach("before_resource_verification");
        if let Some(definitions) = &bound_definitions {
            definitions.verify().map_err(LaunchFailure::resource)?;
            revisions.extend(definitions.revisions());
        }
        if workspace_endpoint
            .is_some_and(|endpoint| Some(endpoint.plugin_pair_revision()) != workflow_client)
            || retained
                .membership
                .is_some_and(|previous| previous.workflow_client != workflow_client)
        {
            return Err("Workflow execution Client changed during capture; rescan to retry".into());
        }
        if retained.membership.is_some()
            && let Some(endpoint) = workspace_endpoint
            && !super::super::workflow_resources::selection_unchanged(
                &workflows,
                &selected,
                endpoint,
                &user_resource_root,
            )
        {
            return Err("Workflow sources changed during capture; rescan to retry".into());
        }
        for (root, scope) in
            std::iter::once((host.home_directory.join("rustx/.agents"), SourceScope::User)).chain(
                authored_workspace
                    .filter(|_| workspace_endpoint.is_none())
                    .map(|root| (root.join(".agents"), SourceScope::Workspace)),
            )
        {
            let mut workflow_revision = retained
                .membership
                .map_or_else(Default::default, |_| user_workflow_revision);
            let actual = super::super::resource_directory::resource_revision(
                &root,
                scope,
                &self.resource_io,
                workspace_endpoint.map(|_| &mut workflow_revision),
            );
            if !revisions.get(&root).is_some_and(|expected| {
                super::super::resource_directory::same_capture(expected, &actual)
            }) {
                return Err(LaunchFailure::at(
                    Some(root),
                    "resources",
                    "authored resources changed during candidate construction",
                    "rescan after source edits settle",
                    "candidate discarded".into(),
                ));
            }
        }
        for file in &project_context_files {
            let bytes = read_bounded(&file.path)?;
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| LaunchFailure::from("instruction text is not UTF-8"))?;
            if crate::runtime::resources::strip_instruction_bom(text) != file.content {
                return Err("instruction input changed during capture; rescan to retry".into());
            }
            revisions.insert(
                file.path.clone(),
                super::super::settings::revision(Some(&bytes)),
            );
        }
        crate::package_io::check_cancelled(&self.resource_io)
            .map_err(|error| LaunchFailure::from(error.to_string()))?;
        let plugin_revisions = plugin_catalogs.revisions();
        for (path, expected) in &revisions {
            if plugin_revisions.contains_key(path)
                || path == &host.home_directory.join("rustx/.agents")
                || path == &locations.workspace.join(".agents")
                || workspace_endpoint.is_some()
                    && path == &locations.workspace.join(".agents/workflows")
                || path == &user_resource_root.join("hooks")
                || path == &locations.workspace.join(".agents/hooks")
                || path.parent() == Some(user_resource_root.join("hooks").as_path())
                || path.parent() == Some(locations.workspace.join(".agents/hooks").as_path())
                || workspace_endpoint.is_some()
                    && path == &locations.workspace.join(".agents/tools")
                || path == &host.config_path
                || path == &locations.workspace.join("rustx.toml")
                || path == Path::new(super::super::session_inputs::CONFIG_DOCUMENT)
                || path.starts_with(super::super::session_inputs::RESOURCES_DOCUMENT)
                || bound_definitions
                    .as_ref()
                    .is_some_and(|definitions| definitions.owns_revision(path))
            {
                continue;
            }
            if expected == super::super::agent_resources::UNREADABLE {
                let boundary = if path.starts_with(&user_resource_root) {
                    &user_resource_root
                } else {
                    &locations.workspace
                };
                if super::super::resource_directory::read_resource(
                    boundary,
                    path,
                    rustx_bounded_file::MAX_RESOURCE_BYTES,
                )
                .is_ok()
                {
                    return Err("Agent became readable during capture; rescan to retry".into());
                }
                continue;
            }
            let bytes = if let Some(endpoint) = workspace_endpoint
                && path
                    == &locations
                        .workspace
                        .join(super::super::mcp_resources::WORKSPACE_DOCUMENT)
            {
                read_bound_mcp(endpoint).map_err(|error| unavailable(path, error.to_string()))?
            } else {
                match read_bounded(path) {
                    Ok(bytes) => Some(bytes),
                    Err(_) if !path.exists() => None,
                    Err(error) => return Err(error.into()),
                }
            };
            if super::super::settings::revision(bytes.as_deref()) != *expected {
                return Err("configuration inputs changed during capture; rescan to retry".into());
            }
        }
        if read_authored_instructions()? != project_context_files {
            return Err(
                "project instruction discovery changed during capture; rescan to retry".into(),
            );
        }
        if let Some(instructions) = bound_instructions {
            instructions.verify_and_append(&mut project_context_files, &mut revisions)?;
        }
        let mut verified_skills = if let Some(endpoint) = workspace_endpoint {
            discovery.verify_bound(endpoint).map_err(skill_error)?
        } else {
            discovery.discover()
        };
        if verified_skills != captured_skills {
            return Err("Skill definitions changed during capture; rescan to retry".into());
        }
        if apply_decisions(&mut verified_skills) != decisions {
            return Err("Skill decisions changed during capture; rescan to retry".into());
        }
        let skill_scope = skill_workspace.map_or_else(
            || crate::skills::AutomaticSkillRoot::user(&host.home_directory),
            crate::skills::AutomaticSkillRoot::workspace,
        );
        revisions.insert(skill_scope.root, skill_discovery.revision());
        if let Some(identity) = authored_identity
            && authored_workspace_identity(&locations.workspace)? != identity
        {
            return Err(workspace_resource_failure(
                &locations.workspace,
                "directory changed during capture",
            ));
        }
        diagnostics.sort();
        diagnostics.dedup();
        diagnostics.truncate(256);
        inspection.resource_diagnostics = diagnostics;
        let revision =
            plugin_binding_revision(source_manifest_revision(&revisions), &plugin_bindings);
        Ok(ProspectiveSessionConfig {
            workflow_client,
            user_workflow_revision,
            component_revisions: [
                application::ApplyUnit::ExecutionPolicy,
                application::ApplyUnit::SharedCapacity,
                application::ApplyUnit::Capabilities,
                application::ApplyUnit::Instructions,
                application::ApplyUnit::Provider,
            ]
            .into_iter()
            .map(|unit| (unit, revision.clone()))
            .collect(),
            source_revisions: revisions,
            effective,
            plugin_catalogs,
            plugin_bindings,
            plugin_mcp_servers,
            skill_discovery,
            project_context_files,
            inspection,
            input: request.clone(),
            sources: host.clone(),
            managed_python,
            workflows: std::sync::Arc::new(workflows),
            subagents,
            root_agent_grants,
            agent_root,
            role_sources,
            locations,
            workspace_resources: authored_identity.map_or(
                WorkspaceResourceAuthority::Bound,
                WorkspaceResourceAuthority::Authored,
            ),
            config: std::sync::Arc::new(config),
            models,
            provenance,
            identity,
            skill_sources,
        })
    }
}

pub(in crate::local_runtime) fn absolute(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.into()
    } else {
        base.join(path)
    }
}

/// Persistent Linux/macOS identity: full lowercase SHA-256 of Unix-native
/// path bytes. The caller supplies the canonical workspace, without further
/// case/Unicode normalization. Never use Rust's unspecified `OsStr` encoding.
pub(in crate::local_runtime) fn workspace_identity(canonical_workspace: &Path) -> String {
    format!(
        "{:x}",
        Sha256::digest(canonical_workspace.as_os_str().as_bytes())
    )
}

pub(in crate::local_runtime) fn canonical_directory(path: &Path) -> Result<PathBuf, String> {
    let path = std::fs::canonicalize(path)
        .map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
    if !path.is_dir() {
        return Err(format!("{} is not a directory", path.display()));
    }
    Ok(path)
}

pub(super) fn authored_workspace_identity(
    path: &Path,
) -> Result<WorkspaceResourceIdentity, LaunchFailure> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| workspace_resource_failure(path, error))?;
    if !metadata.is_dir() || !std::fs::canonicalize(path).is_ok_and(|canonical| canonical == path) {
        return Err(workspace_resource_failure(
            path,
            "Workspace directory was replaced or redirected",
        ));
    }
    Ok(WorkspaceResourceIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

pub(in crate::local_runtime) fn plugin_skill_packages(
    catalogs: &super::super::plugin_resources::PluginCatalogs,
    bindings: &super::super::plugin_resources::PluginBindingSet,
) -> Vec<crate::skills::SkillPackage> {
    let mut packages: Vec<_> = bindings
        .enabled()
        .filter_map(|plugin| {
            let source_id = &plugin.provenance.reference.source;
            let root = plugin.retained.as_ref().map_or_else(
                || {
                    catalogs
                        .get(source_id.scope)
                        .map(|catalog| catalog.collection.join(source_id.binding.as_str()))
                },
                |retained| Some(retained.root.clone()),
            )?;
            let source = match source_id.scope {
                crate::plugins::PluginSourceScope::User => crate::skills::SkillSource::User,
                crate::plugins::PluginSourceScope::Workspace => {
                    crate::skills::SkillSource::Workspace
                }
            };
            Some((plugin, root, source))
        })
        .flat_map(|(plugin, root, source)| {
            plugin.descriptor.skills.iter().filter_map(move |skill| {
                if plugin
                    .disabled_resources
                    .contains(&format!("skill:{}", skill.frontmatter.name))
                {
                    return None;
                }
                crate::skills::SkillPackage::from_plugin(
                    &plugin.provenance,
                    &root,
                    skill,
                    source,
                    plugin
                        .retained
                        .as_ref()
                        .map(|package| package.lease.clone()),
                )
            })
        })
        .collect();
    packages.sort_by(|left, right| left.name().cmp(right.name()));
    packages
}

fn workspace_resource_failure(path: &Path, detail: impl std::fmt::Display) -> LaunchFailure {
    LaunchFailure::at(
        Some(path.to_path_buf()),
        "resources",
        "Workspace authored resources unavailable",
        "restore the previously admitted Workspace resource directory",
        detail.to_string(),
    )
}

pub(in crate::local_runtime) fn storage_disjoint(
    runtime_root: &Path,
    workspace: &Path,
) -> Result<(), String> {
    if runtime_root.starts_with(workspace) || workspace.starts_with(runtime_root) {
        return Err("runtime_root must be disjoint from the workspace".into());
    }
    Ok(())
}

pub(in crate::local_runtime) fn normalize_missing(path: &Path) -> Result<PathBuf, String> {
    if present_on_disk(path)? {
        return std::fs::canonicalize(path).map_err(|e| e.to_string());
    }
    let parent = path.parent().ok_or("path has no existing ancestor")?;
    let name = path.file_name().ok_or("invalid path component")?;
    Ok(normalize_missing(parent)?.join(name))
}

fn unavailable(path: &Path, detail: String) -> LaunchFailure {
    LaunchFailure::at(
        Some(path.into()),
        "$",
        "selected configuration file is unavailable",
        "correct the selected path or create the file",
        detail,
    )
}

fn client_detail(error: crate::runtime_client::types::RuntimeClientError) -> String {
    match error {
        crate::runtime_client::types::RuntimeClientError::InvalidRequest { message } => message,
        other => format!("{other:?}"),
    }
}

/// Admit a `rustx.toml` ([`AdmittedSource::admit`]): a pathname reached only
/// by following a symlink, or through a non-directory, is unavailable.
fn admit_source(path: &Path) -> Result<AdmittedSource, LaunchFailure> {
    AdmittedSource::admit(path).map_err(|error| {
        unavailable(
            path,
            format!("its directory cannot be reached without following a symlink: {error}"),
        )
    })
}

fn read_document(source: &AdmittedSource) -> Result<Option<Vec<u8>>, LaunchFailure> {
    source
        .read()
        .map_err(|error| unavailable(source.path(), client_detail(error)))
}

fn read_bound_document(
    endpoint: &LocalExecutionEndpoint,
    path: &Path,
    name: &str,
) -> Result<WorkspaceDocumentSnapshot, LaunchFailure> {
    endpoint
        .workspace_document(Path::new(name))
        .map_err(|error| unavailable(path, format!("Execution Client: {error}")))
}

pub(crate) fn read_bound_mcp(
    endpoint: &LocalExecutionEndpoint,
) -> std::io::Result<Option<Vec<u8>>> {
    let name = super::super::mcp_resources::WORKSPACE_DOCUMENT;
    endpoint
        .workspace_document(Path::new(name))
        .map(|snapshot| snapshot.document.map(|(bytes, _)| bytes))
}

struct BoundInstructions<'a> {
    endpoint: &'a LocalExecutionEndpoint,
    path: PathBuf,
    document: Option<(Vec<u8>, rustx_execution_protocol::FileStamp)>,
    dependencies: std::collections::BTreeSet<PathBuf>,
}

impl<'a> BoundInstructions<'a> {
    fn read(
        endpoint: &'a LocalExecutionEndpoint,
        workspace: &Path,
        observed: &mut application::BoundSourceReads,
    ) -> Result<Self, LaunchFailure> {
        let path = workspace.join(crate::runtime::resources::PROJECT_CONTEXT_FILENAME);
        let mut dependencies = std::collections::BTreeSet::new();
        let document = Self::capture(endpoint, &path, &mut dependencies);
        #[cfg(test)]
        for dependency in &dependencies {
            rustx_bounded_file::record_read(dependency);
        }
        observed.instructions.clone_from(&dependencies);
        Ok(Self {
            endpoint,
            path,
            document: document?,
            dependencies,
        })
    }

    fn capture(
        endpoint: &LocalExecutionEndpoint,
        path: &Path,
        dependencies: &mut std::collections::BTreeSet<PathBuf>,
    ) -> Result<Option<(Vec<u8>, rustx_execution_protocol::FileStamp)>, LaunchFailure> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        endpoint
            .read_workspace_source(path, deadline, |connection, relative| {
                let resolved = connection.resolve_resource_entry_until(relative, deadline)?;
                let leaves = resolved.dependencies.iter().chain(resolved.entry.as_ref().map(|(path, _)| path));
                for leaf in leaves {
                    dependencies.extend(
                        leaf.ancestors()
                            .take_while(|ancestor| !ancestor.as_os_str().is_empty())
                            .map(|ancestor| endpoint.workspace().join(ancestor)),
                    );
                }
                let Some((resolved_path, entry)) = resolved.entry else {
                    if let Some(last) = resolved.dependencies.last() {
                        match connection.entry_metadata_until(last, deadline) {
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(error) => return Err(error),
                            Ok(_) => return Err(std::io::Error::other("Workspace instruction path cannot be resolved within the registered directory")),
                        }
                    }
                    return Ok(None);
                };
                if entry.kind != rustx_execution_protocol::EntryKind::RegularFile {
                    return Ok(None);
                }
                let (bytes, stamp) = connection.read_bounded_file(
                    &resolved_path,
                    rustx_bounded_file::MAX_RESOURCE_BYTES,
                    deadline,
                    || Ok(()),
                )?;
                if stamp != entry.stamp {
                    return Err(std::io::Error::other("project instruction target changed during capture"));
                }
                Ok(Some((bytes, stamp)))
            })
            .map_err(|error| {
                LaunchFailure::at(
                    Some(path.into()),
                    "projectInstructions",
                    "Workspace instructions are unavailable from the Execution Client",
                    "check the bound Workspace and instruction file",
                    error.to_string(),
                )
            })
    }

    fn verify_and_append(
        self,
        files: &mut Vec<crate::runtime::ProjectContextFile>,
        revisions: &mut BTreeMap<PathBuf, String>,
    ) -> Result<(), LaunchFailure> {
        let mut dependencies = std::collections::BTreeSet::new();
        if Self::capture(self.endpoint, &self.path, &mut dependencies)? != self.document
            || dependencies != self.dependencies
        {
            return Err(LaunchFailure::at(
                Some(self.path),
                "projectInstructions",
                "Workspace instructions changed during capture",
                "rescan after source edits settle",
                "candidate discarded".into(),
            ));
        }
        if let Some((bytes, _)) = self.document {
            let text = std::str::from_utf8(&bytes).map_err(|error| {
                LaunchFailure::at(
                    Some(self.path.clone()),
                    "projectInstructions",
                    "Workspace instruction text is not UTF-8",
                    "save the instructions as UTF-8",
                    error.to_string(),
                )
            })?;
            let content = crate::runtime::resources::strip_instruction_bom(text).to_owned();
            revisions.insert(
                self.path.clone(),
                super::super::settings::revision(Some(&bytes)),
            );
            files.retain(|file| file.path != self.path);
            files.push(crate::runtime::ProjectContextFile {
                path: self.path,
                content,
            });
        }
        Ok(())
    }
}

fn reread(source: &AdmittedSource) -> Result<Option<Vec<u8>>, LaunchFailure> {
    source.reread().map_err(|failure| match failure {
        SourceReread::Redirected => unavailable(
            source.path(),
            "its directory was replaced or redirected; rustX never follows it".into(),
        ),
        SourceReread::Unadmitted(error) => unavailable(
            source.path(),
            format!("its directory cannot be reached without following a symlink: {error}"),
        ),
        SourceReread::Unreadable(error) => unavailable(source.path(), client_detail(error)),
    })
}

fn layer_of(
    path: &Path,
    bytes: Option<&[u8]>,
    workspace: bool,
) -> Result<RuntimeLayer, LaunchFailure> {
    bytes.map_or_else(
        || Ok(RuntimeLayer::default()),
        |bytes| parse_layer(path, bytes, workspace),
    )
}

pub(in crate::local_runtime) fn parse_layer(
    path: &Path,
    bytes: &[u8],
    workspace: bool,
) -> Result<RuntimeLayer, LaunchFailure> {
    let layer =
        super::super::authoring::parse_runtime_layer(bytes).map_err(|error| match error {
            super::super::authoring::RuntimeLayerParseFailure::Invalid(error) => {
                LaunchFailure::parse(path, error)
            }
            super::super::authoring::RuntimeLayerParseFailure::RemovedPolicy(key) => {
                let detail = super::super::authoring::removed_policy_diagnostic(key);
                LaunchFailure::at(
                    Some(path.into()),
                    key,
                    "obsolete resource policy",
                    &detail,
                    detail.clone(),
                )
            }
            super::super::authoring::RuntimeLayerParseFailure::ObsoleteTools => LaunchFailure::at(
                Some(path.into()),
                "agent.tools",
                "obsolete tool settings",
                super::super::authoring::OBSOLETE_TOOLS_DIAGNOSTIC,
                super::super::authoring::OBSOLETE_TOOLS_DIAGNOSTIC.to_owned(),
            ),
            super::super::authoring::RuntimeLayerParseFailure::RemovedContext => LaunchFailure::at(
                Some(path.into()),
                "context",
                "obsolete context settings",
                super::super::authoring::REMOVED_CONTEXT_DIAGNOSTIC,
                super::super::authoring::REMOVED_CONTEXT_DIAGNOSTIC.to_owned(),
            ),
        })?;
    source_restrictions(path, &layer, workspace)?;
    Ok(layer)
}

pub(in crate::local_runtime) fn source_restrictions(
    path: &Path,
    layer: &RuntimeLayer,
    workspace: bool,
) -> Result<(), LaunchFailure> {
    for (key, package) in layer.plugin_packages.iter().flatten() {
        let valid = if package.enabled.is_none() {
            workspace
                && package.reference.is_none()
                && package.mcp.is_empty()
                && (!package.disabled_resources.is_empty() || package.root.is_some())
        } else {
            !package.disabled_resources.contains("package")
        };
        if !valid {
            return Err(LaunchFailure::at(
                Some(path.into()),
                &format!("plugin_packages.{key}"),
                "invalid plugin binding or inherited exclusions",
                "set enabled for bindings, or specify only disabled_resources for an inherited Workspace plugin",
                "Only Workspace exclusions can omit enabled or exclude the whole package".into(),
            ));
        }
    }
    if workspace && layer.hook_grants.is_some() {
        return Err(LaunchFailure::at(
            Some(path.into()),
            "hook_grants",
            "Workspace cannot grant hook execution",
            "author hook_grants in User rustx.toml",
            "Workspace grants require User authority".into(),
        ));
    }
    if workspace && layer.app_server.is_some() {
        return Err(LaunchFailure::at(
            Some(path.into()),
            "app_server",
            "App Server process policy cannot be authored by a Workspace",
            "author app_server in the bound User rustx.toml",
            "process policy belongs to the User scope; native application distinguishes live limits from restart bindings".into(),
        ));
    }
    Ok(())
}

pub(in crate::local_runtime) fn present_on_disk(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("cannot inspect {}: {error}", path.display())),
    }
}

/// Internal source identity: version tag, u64 big-endian entry count, then
/// length-prefixed Unix path bytes and revision bytes in `PathBuf` `BTreeMap` order.
/// Framing distinguishes both field and entry boundaries without requiring
/// filesystem paths to be Unicode or allocating a serialized manifest.
pub(in crate::local_runtime) fn source_manifest_revision(
    revisions: &BTreeMap<PathBuf, String>,
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"rustx-source-manifest-v1");
    hash.update((revisions.len() as u64).to_be_bytes());
    for (path, revision) in revisions {
        let revision =
            super::super::resource_directory::capture_token(revision).unwrap_or(revision);
        for bytes in [path.as_os_str().as_bytes(), revision.as_bytes()] {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
    format!("{:x}", hash.finalize())
}

fn plugin_binding_revision(
    source_revision: String,
    bindings: &super::super::plugin_resources::PluginBindingSet,
) -> String {
    let mut retained = bindings
        .enabled()
        .filter_map(|plugin| Some((plugin, plugin.retained.as_ref()?)))
        .peekable();
    if retained.peek().is_none() {
        return source_revision;
    }
    let mut hash = Sha256::new();
    hash.update(b"rustx-bound-plugin-revision-v1");
    hash.update(source_revision);
    for (plugin, package) in retained {
        let binding = plugin.provenance.binding.as_str().as_bytes();
        hash.update((binding.len() as u64).to_be_bytes());
        hash.update(binding);
        hash.update(plugin.cache_key.storage_key());
        hash.update(package.pair.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

pub(in crate::local_runtime) struct MetadataAdmission {
    pub(in crate::local_runtime) definitions: Vec<crate::tools::types::ToolDefinition>,
    pub(in crate::local_runtime) catalog: crate::capabilities::AvailableToolCatalog,
    pub(in crate::local_runtime) availability: crate::capabilities::CapabilityAvailability,
    pub(in crate::local_runtime) native_leaves:
        std::collections::BTreeSet<crate::runtime::identity::ToolId>,
}

impl MetadataAdmission {
    pub(in crate::local_runtime) fn compose(
        config: &super::CurrentRuntimeConfig,
        subagents: &crate::runtime::subagent::AgentCatalog,
        workflows: &crate::runtime::workflow::WorkflowCatalog,
        managed_python: &crate::runtime::resources::ManagedPythonCatalog,
        plugin_mcp_servers: &crate::tools::mcp::McpServerBindings,
    ) -> Self {
        let main_subagents =
            subagents.selected_definitions(&config.agent.agents.iter().cloned().collect());
        let native_metadata = crate::tools::native::definitions(
            crate::tools::NativeToolPolicies::default(),
            &main_subagents,
        );
        let native_leaves = native_metadata
            .iter()
            .filter(|(_, policy)| *policy == crate::tools::deadline::ForegroundPolicy::Leaf)
            .map(|(definition, _)| definition.id.clone())
            .collect();
        let mut definitions: Vec<_> = native_metadata
            .into_iter()
            .map(|(definition, _)| definition)
            .collect();
        definitions.extend(
            workflows
                .entries()
                .values()
                .map(|entry| &entry.source)
                .map(|program| crate::tools::native::workflow_definition(program)),
        );
        let availability = config
            .mcp_servers
            .keys()
            .chain(plugin_mcp_servers.keys())
            .cloned()
            .map(crate::capabilities::ToolSourceId::Mcp)
            .chain(managed_python.packages().keys().cloned())
            .map(|id| (id, crate::capabilities::CapabilitySourceState::Unprepared))
            .collect();
        Self {
            catalog: crate::capabilities::AvailableToolCatalog::metadata(definitions.clone()),
            definitions,
            availability,
            native_leaves,
        }
    }
}

#[cfg(test)]
mod source_manifest_tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn exact_path_bytes_and_revisions_determine_identity() {
        let a = PathBuf::from(OsString::from_vec(b"/config-\xfe".to_vec()));
        let b = PathBuf::from(OsString::from_vec(b"/config-\xff".to_vec()));
        assert_eq!(a.to_string_lossy(), b.to_string_lossy());
        let manifest = BTreeMap::from([(a.clone(), "revision-x".into())]);
        let identity = source_manifest_revision(&manifest);
        assert_eq!(identity, source_manifest_revision(&manifest));
        assert_ne!(
            identity,
            source_manifest_revision(&BTreeMap::from([(b, "revision-x".into())]))
        );
        assert_ne!(
            identity,
            source_manifest_revision(&BTreeMap::from([(a, "revision-y".into())]))
        );
    }

    #[test]
    fn field_and_entry_boundaries_are_unambiguous() {
        let manifest = |entries: &[(&str, &str)]| {
            entries
                .iter()
                .map(|(path, revision)| (PathBuf::from(path), (*revision).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        assert_ne!(
            source_manifest_revision(&manifest(&[("ab", "c")])),
            source_manifest_revision(&manifest(&[("a", "bc")]))
        );
        assert_ne!(
            source_manifest_revision(&manifest(&[("a", "bcde")])),
            source_manifest_revision(&manifest(&[("a", "b"), ("c", "de")]))
        );
        assert_ne!(
            source_manifest_revision(&manifest(&[("a", "bc"), ("d", "e")])),
            source_manifest_revision(&manifest(&[("a", "b"), ("cd", "e")]))
        );
        let ordered = manifest(&[("a", "b"), ("c", "de")]);
        let reversed = manifest(&[("c", "de"), ("a", "b")]);
        assert_eq!(
            source_manifest_revision(&ordered),
            source_manifest_revision(&reversed)
        );
    }
}
