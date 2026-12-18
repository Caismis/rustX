use std::{path::Path, sync::Arc};

use super::super::{LocalExecutionEndpoint, SessionRuntimeManager};
use crate::local_runtime::{
    configuration::{
        application::ApplyUnit,
        observation::SourceWriteReceipt,
        settings::{
            self, ConfigMutation, SettingsError, SourceMutation, SourceTarget, TransferRejection,
        },
    },
    plugin_management::{
        MAX_SETTINGS_REVISION, PluginDirectoryOperation, PluginDirectorySource, PluginInventory,
        PluginInventoryPage, PluginList, PluginListTarget, PluginRefresh, PluginRefreshResult,
        PluginSessionApplication, PluginSessionCut,
        directory::{self, ImportSource, LocalInstallation},
    },
    session_inputs::{SessionPluginEdit, SessionPluginOverride},
};
use crate::plugins::{
    PLUGIN_REFRESH_STATE, PluginDiagnostic, PluginRef, PluginRefreshState, PluginRelease,
    PluginSourceScope, force_local_plugin_refresh,
};
use crate::runtime::identity::SessionId;

impl SessionRuntimeManager {
    fn scoped_plugin_inventory(
        &self,
        source: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> Result<PluginInventory, SettingsError> {
        self.configuration.plugin_inventory(
            source,
            endpoint,
            None,
            source.workspace().is_some() && endpoint.is_none(),
        )
    }

    fn session_plugin_inventory(
        &self,
        session: &SessionId,
    ) -> Result<PluginInventory, SettingsError> {
        let (view, settings, adopted, observed_catalogs, observed_bindings, endpoint) = {
            let application = self.applications.lock();
            let catalog = self.sessions.catalog.blocking_lock();
            let (_, settings) = catalog
                .lineage(session, None)
                .map_err(|_| SettingsError::Invalid)?;
            let settings_revision = catalog
                .settings_revision(session)
                .map_err(|_| SettingsError::Invalid)?;
            if settings_revision > MAX_SETTINGS_REVISION {
                return Err(SettingsError::Invalid);
            }
            let endpoint = self.configuration_endpoint(session).and_then(|endpoint| {
                if endpoint
                    .as_ref()
                    .is_some_and(|endpoint| endpoint.control().is_none())
                {
                    Err(super::super::error("Execution Client disconnected"))
                } else {
                    Ok(endpoint)
                }
            });
            let adopted = endpoint
                .as_ref()
                .is_ok_and(Option::is_some)
                .then(|| self.configuration_runtime(session))
                .flatten()
                .map(|runtime| runtime.configuration_cut());
            let observed = application
                .latest_bound_source(session.as_ref())
                .map(|(source, _)| source);
            let desired = application.view(session.as_ref());
            let view = PluginSessionApplication {
                session_id: session.clone(),
                settings_revision,
                desired_application: desired.as_ref().map(|desired| desired.desired.clone()),
                capability_unit: desired
                    .and_then(|desired| desired.units.get(&ApplyUnit::Capabilities).cloned()),
                adopted_binding_revision: adopted
                    .as_ref()
                    .map(|cut| cut.binding_revision.to_string()),
            };
            (
                view,
                settings,
                adopted,
                observed.map(|source| source.plugin_catalogs.clone()),
                observed.map(|source| source.plugin_bindings.clone()),
                endpoint,
            )
        };
        let target = SourceTarget::Workspace {
            directory: settings.cwd.clone(),
        };
        let session = PluginSessionCut {
            view,
            settings,
            adopted,
            observed_catalogs,
            observed_bindings,
        };
        let endpoint = endpoint
            .as_ref()
            .ok()
            .and_then(|endpoint| endpoint.as_deref());
        self.configuration
            .plugin_inventory(&target, endpoint, Some(session), endpoint.is_none())
    }

    pub(crate) fn list_plugins(
        &self,
        request: PluginList,
        source: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> Result<PluginInventoryPage, SettingsError> {
        let inventory = match &request.target {
            PluginListTarget::Session { session_id } => self.session_plugin_inventory(session_id),
            _ => self.scoped_plugin_inventory(source, endpoint),
        }?;
        inventory.into_page(request)
    }

    pub(crate) fn bound_plugin_mcp_definitions(
        &self,
        target: &SourceTarget,
        endpoint: &LocalExecutionEndpoint,
        source: &settings::SourceView<
            std::collections::BTreeMap<crate::runtime::identity::McpServerId, settings::McpView>,
        >,
        cursor: Option<&str>,
    ) -> Result<
        (
            Vec<crate::runtime::capability_inspection::ResourceDefinition>,
            Option<String>,
        ),
        SettingsError,
    > {
        let (catalogs, bindings) = self
            .configuration
            .configured_plugin_components(target, Some(endpoint))?;
        let definitions =
            crate::local_runtime::plugin_management::mcp_definitions(&catalogs, &bindings).filter(
                |definition| {
                    !source.authored.as_ref().is_some_and(|native| {
                        native.keys().any(|id| id.as_str() == definition.name)
                    })
                },
            );
        plugin_page(&source.revision, definitions, cursor)
    }

    pub(crate) fn write_plugin_config(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        expected: &str,
        mutation: ConfigMutation,
    ) -> Result<SourceWriteReceipt, SettingsError> {
        let membership = matches!(
            mutation,
            ConfigMutation::PluginPackage { .. } | ConfigMutation::PluginSkillSelected { .. }
        );
        let lock = (membership || endpoint.is_none()).then(|| self.applications.lock());
        let result = self.commit_plugin_config(target, endpoint, expected, mutation);
        let mut application = lock.unwrap_or_else(|| self.applications.lock());
        if membership && let Ok((revision, document)) = result {
            return Ok(self.publish_membership(&mut application, target, revision, document));
        }
        self.finish_source_transaction(
            target,
            endpoint.is_some(),
            application,
            result.map(|(revision, _)| revision),
        )
    }

    fn commit_plugin_config(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        expected: &str,
        mut mutation: ConfigMutation,
    ) -> Result<(String, String), SettingsError> {
        if target.workspace().is_some()
            && let ConfigMutation::PluginPackage {
                authored: Some(policy),
                ..
            } = &mut mutation
            && policy.enabled == Some(true)
            && let Some(selector) = policy.reference.as_mut()
            && selector.scope == PluginSourceScope::User
        {
            selector.authority = None;
        }
        let Some(endpoint) = endpoint else {
            if target.workspace().is_some() {
                return Err(SettingsError::ExecutionUnavailable);
            }
            return self
                .configuration
                .write_source_settings(target, expected, SourceMutation::Config { mutation })
                .map(|revision| (revision.clone(), revision));
        };
        if matches!(mutation, ConfigMutation::AppServer { .. }) {
            return Err(SettingsError::Invalid);
        }
        let mut document = self.configuration.plugin_document(target, Some(endpoint))?;
        if document.revision != expected {
            return Err(directory::conflict(target, expected, &document.revision));
        }
        let inherited = if matches!(mutation, ConfigMutation::PluginSkillSelected { .. }) {
            self.configuration
                .plugin_document(&SourceTarget::User, None)?
                .layer
                .agent
        } else {
            None
        };
        if !settings::apply(&mut document.layer, mutation, inherited.as_ref())? {
            return Ok((document.revision, document.content_revision));
        }
        let path = endpoint.workspace().join("rustx.toml");
        crate::local_runtime::configuration::capture::source_restrictions(
            &path,
            &document.layer,
            true,
        )
        .map_err(|_| SettingsError::Invalid)?;
        let candidate = settings::encode(document.layer)?;
        let deadline = directory::deadline();
        let result = endpoint.read_workspace_source(&path, deadline, |connection, relative| {
            connection.write_file(
                relative,
                &candidate,
                document.wire_revision.as_deref(),
                |_| Ok(()),
            )
        });
        if let Err(error) = result {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                let actual = self.configuration.plugin_document(target, Some(endpoint))?;
                return Err(directory::conflict(target, expected, &actual.revision));
            }
            return Err(directory::source_io(error));
        }
        let current = self
            .configuration
            .plugin_document(target, Some(endpoint))
            .map_err(|_| SettingsError::Committed)?;
        let revision = crate::local_runtime::settings::revision(Some(&candidate));
        if current.content_revision != revision {
            return Err(SettingsError::Committed);
        }
        Ok((current.revision, revision))
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn write_plugin_directory(
        &self,
        target: &SourceTarget,
        target_endpoint: Option<&Arc<LocalExecutionEndpoint>>,
        source_endpoint: Option<Arc<LocalExecutionEndpoint>>,
        expected: &str,
        operation: PluginDirectoryOperation,
    ) -> Result<(SourceWriteReceipt, Vec<PluginDiagnostic>), SettingsError> {
        let endpoint = target_endpoint.map(Arc::as_ref);
        let inventory = self.scoped_plugin_inventory(target, endpoint)?;
        directory::check_directory(target, &inventory, expected)?;
        let collection = directory::collection(target, &self.configuration);
        let catalog = if target.workspace().is_some() {
            inventory
                .catalogs
                .workspace
                .as_ref()
                .ok_or(SettingsError::ExecutionUnavailable)?
        } else {
            &inventory.catalogs.user
        };
        let transaction;
        let mut application = None;
        let result = match operation {
            PluginDirectoryOperation::Import { binding, source } => {
                let source = ImportSource::open(
                    source,
                    source_endpoint,
                    &self.configuration,
                    &self.environment,
                )?;
                let destination = collection.join(binding.as_str());
                let registered = source
                    .server_path()
                    .is_some_and(|directory| endpoint.is_none() && directory == destination)
                    || source.client_path().is_some_and(|(directory, source)| {
                        target_endpoint.is_some_and(|target| Arc::ptr_eq(source, target))
                            && directory == destination
                    });
                if catalog.installations.contains_key(&binding) && registered {
                    source.manifest_digest().map(|_| Vec::new())
                } else if catalog.installations.contains_key(&binding) {
                    Err(SettingsError::TransferRejected(
                        TransferRejection::NameTaken,
                    ))
                } else {
                    #[cfg(test)]
                    self.configuration
                        .test_hooks
                        .reach("before_plugin_import_copy");
                    if let Some(endpoint) = target_endpoint {
                        let authority =
                            directory::root_revision(target, &self.configuration, Some(endpoint))
                                .map_err(directory::source_io)?;
                        endpoint.import_plugin_installation(&source, &binding, &authority)
                    } else {
                        transaction =
                            LocalInstallation::open(collection).map_err(directory::source_io)?;
                        transaction.import(&source, &binding, || {
                            application = Some(self.applications.lock());
                            directory::check_directory(
                                target,
                                &self.scoped_plugin_inventory(target, None)?,
                                expected,
                            )
                        })
                    }
                }
            }
            PluginDirectoryOperation::Remove {
                binding,
                expected_installation,
            } => {
                let current = inventory
                    .installation_revisions
                    .get(&binding)
                    .map_or("absent", String::as_str);
                if current != expected_installation || !catalog.installations.contains_key(&binding)
                {
                    return Err(directory::conflict(target, &expected_installation, current));
                }
                if let Some(endpoint) = endpoint {
                    let deadline = directory::deadline();
                    let authority =
                        directory::root_revision(target, &self.configuration, Some(endpoint))
                            .map_err(directory::source_io)?;
                    let request =
                        rustx_execution_protocol::skills::Request::RemovePluginInstallation {
                            binding: binding.as_str().into(),
                            workspace_authority: authority,
                            installation_revision: expected_installation,
                        };
                    endpoint
                        .read_workspace_source(endpoint.workspace(), deadline, |connection, _| {
                            connection
                                .package_transfer_until(
                                    rustx_execution_protocol::skills::PackageCollection::Plugin,
                                    &request,
                                    deadline,
                                )
                                .map(|_| ())
                        })
                        .map_err(directory::source_io)
                } else {
                    transaction =
                        LocalInstallation::open(collection).map_err(directory::source_io)?;
                    transaction.remove(&binding, &expected_installation, || {
                        application = Some(self.applications.lock());
                        directory::check_directory(
                            target,
                            &self.scoped_plugin_inventory(target, None)?,
                            expected,
                        )
                    })
                }
                .map(|()| Vec::new())
            }
        };
        let mut diagnostics = Vec::new();
        let result = result.and_then(|denied| {
            diagnostics = denied
                .iter()
                .map(|path| PluginDiagnostic::skipped_link(path))
                .collect();
            self.scoped_plugin_inventory(target, endpoint)
                .ok()
                .and_then(|inventory| inventory.directory_revision)
                .ok_or(SettingsError::Committed)
        });
        self.finish_source_transaction(
            target,
            endpoint.is_some(),
            application.unwrap_or_else(|| self.applications.lock()),
            result,
        )
        .map(|receipt| (receipt, diagnostics))
    }

    pub(super) fn finish_source_transaction(
        &self,
        target: &SourceTarget,
        bound_source: bool,
        application: std::sync::MutexGuard<
            '_,
            crate::local_runtime::configuration::application::ApplicationState,
        >,
        result: Result<String, SettingsError>,
    ) -> Result<SourceWriteReceipt, SettingsError> {
        self.finish_transaction(target, bound_source, application, result, None)
    }

    pub(super) fn finish_transaction(
        &self,
        target: &SourceTarget,
        bound_source: bool,
        mut application: std::sync::MutexGuard<
            '_,
            crate::local_runtime::configuration::application::ApplicationState,
        >,
        result: Result<String, SettingsError>,
        approval_base: Option<&str>,
    ) -> Result<SourceWriteReceipt, SettingsError> {
        let publish = result.is_ok() || matches!(&result, Err(SettingsError::Committed));
        let bound = if publish {
            let bound = if bound_source {
                self.collect_configuration_consumers(&mut application, target)
            } else {
                self.capture_source_consumers(&mut application, target)
            };
            self.applications.notify(&application);
            bound
        } else {
            Vec::new()
        };
        drop(application);
        if publish {
            self.applications.run(self.clone());
            let consumers: Vec<_> = bound
                .iter()
                .map(|capture| capture.session.clone())
                .collect();
            self.capture_consumers(bound, approval_base.zip(result.as_deref().ok()));
            if let Some(directory) = target.workspace().filter(|_| bound_source) {
                let mut application = self.applications.lock();
                application.record_bound_reconciliation(target, directory, &consumers);
                self.applications.notify(&application);
            }
        }
        result.map(|revision| SourceWriteReceipt {
            revision,
            configuration_revision: self
                .applications
                .lock()
                .view(&target.application_scope())
                .map(|view| view.version),
        })
    }

    fn advance_plugin_refresh(
        &self,
        source: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        reference: &PluginRef,
        expected: Option<&str>,
    ) -> std::io::Result<String> {
        use std::io;
        let collection = directory::collection(source, &self.configuration);
        let agents = collection.parent().expect("plugin collection parent");
        let Some(endpoint) = endpoint else {
            if source.workspace().is_some() {
                return Err(io::ErrorKind::NotConnected.into());
            }
            return force_local_plugin_refresh(agents, reference, expected);
        };
        let path = agents.join(PLUGIN_REFRESH_STATE);
        let relative = path
            .strip_prefix(endpoint.workspace())
            .map_err(io::Error::other)?;
        let snapshot = endpoint.workspace_document(relative)?;
        let (revision, bytes) = PluginRefreshState::prepare_refresh(
            snapshot
                .document
                .as_ref()
                .map(|(bytes, _)| bytes.as_slice()),
            agents,
            Some(endpoint),
            reference,
            expected,
        )?;
        let original = snapshot
            .document
            .as_ref()
            .map(|(_, stamp)| stamp.revision.as_str());
        let deadline = directory::deadline();
        endpoint.read_workspace_source(&path, deadline, |connection, relative| {
            if connection.plugin_source_authority(deadline)? != reference.source.authority {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            connection.write_file(relative, &bytes, original, |_| Ok(()))
        })?;
        Ok(revision)
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn refresh_plugin(
        &self,
        request: &PluginRefresh,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> Result<PluginRefreshResult, PluginRefreshError> {
        let session_id = match &request.target {
            PluginListTarget::Session { session_id } => Some(session_id),
            _ => None,
        };
        let inventory = if let Some(session_id) = session_id {
            self.session_plugin_inventory(session_id)?
        } else {
            self.scoped_plugin_inventory(target, endpoint)?
        };
        let (reference, local_policy) = inventory
            .refresh_source(&request.binding)
            .ok_or(SettingsError::Invalid)?;
        let current = inventory.refresh_token(&request.binding, &reference);
        let (expected_source, expected_release) = request
            .expected_revision
            .split_once(':')
            .ok_or(SettingsError::Invalid)?;
        let (current_source, current_release) = current.split_once(':').expect("refresh token");
        if expected_source != current_source {
            return Err(directory::conflict(target, &request.expected_revision, &current).into());
        }
        let release_changed = expected_release != current_release;
        let force = request.force || matches!(reference.release, PluginRelease::Unversioned);
        let session = inventory.session();
        let pin = session
            .and_then(|session| session.settings.session_resources.as_ref())
            .and_then(|resources| resources.plugins.get(&request.binding))
            .and_then(|choice| match choice {
                SessionPluginOverride::Bind(pin) => Some(pin),
                SessionPluginOverride::Disabled => None,
            });
        let pin_release_changed =
            pin.is_some_and(|pin| pin.name != reference.name || pin.release != reference.release);
        let live_version = match &reference.release {
            PluginRelease::Version(version) => Some(version),
            PluginRelease::Unversioned => None,
        };
        let version_policy = local_policy.filter(|policy| {
            policy.reference.as_ref().is_some_and(|selector| {
                selector.version.is_some() && selector.version.as_ref() != live_version
            })
        });
        if request.force && (pin_release_changed || version_policy.is_some()) {
            return Err(SettingsError::Invalid.into());
        }

        let session_endpoint = if let Some(session_id) = session_id
            && reference.source.scope == PluginSourceScope::Workspace
        {
            self.configuration_endpoint(session_id)
                .map_err(|_| SettingsError::ExecutionUnavailable)?
        } else {
            None
        };
        let workspace_endpoint = session_endpoint.as_deref().or(endpoint);
        let observation_target = session.map_or_else(
            || target.clone(),
            |session| SourceTarget::Workspace {
                directory: session.settings.cwd.clone(),
            },
        );
        let source = match reference.source.scope {
            PluginSourceScope::User => SourceTarget::User,
            PluginSourceScope::Workspace => observation_target.clone(),
        };
        let source_endpoint = source.workspace().and(workspace_endpoint);
        let document_revision = inventory.document.as_ref().map(|doc| doc.revision.clone());
        let mut changed = force || release_changed;
        if force {
            self.advance_plugin_refresh(
                &source,
                source_endpoint,
                &reference,
                inventory.refresh_generation(&reference),
            )
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    let observed = if let Some(session_id) = session_id {
                        self.session_plugin_inventory(session_id)
                    } else {
                        self.scoped_plugin_inventory(target, endpoint)
                    };
                    let actual = observed.ok().and_then(|inventory| {
                        let (live, _) = inventory.refresh_source(&request.binding)?;
                        Some(inventory.refresh_token(&request.binding, &live))
                    });
                    directory::conflict(
                        target,
                        &request.expected_revision,
                        actual.as_deref().unwrap_or("unavailable"),
                    )
                } else {
                    directory::source_io(error)
                }
            })?;
        }
        let mut settings_revision = None;
        let application = if let Some(session) = session {
            let session_id = &session.view.session_id;
            settings_revision = Some(if pin_release_changed {
                changed = true;
                self.write_session_inputs_blocking(
                    session_id,
                    session.view.settings_revision,
                    None,
                    None,
                    Some(SessionPluginEdit {
                        binding: request.binding.clone(),
                        value: Some(SessionPluginOverride::Bind((&reference).into())),
                    }),
                )?
            } else {
                session.view.settings_revision
            });
            if force || release_changed {
                self.finish_source_transaction(
                    &source,
                    source_endpoint.is_some(),
                    self.applications.lock(),
                    Ok(current),
                )?;
            }
            self.configuration_application(session_id)
        } else {
            let document_revision = document_revision.ok_or(SettingsError::ExecutionUnavailable)?;
            if !request.force
                && let Some(policy) = version_policy
            {
                let mut policy = policy.clone();
                policy.reference.as_mut().expect("explicit version").version =
                    match &reference.release {
                        PluginRelease::Version(version) => Some(version.clone()),
                        PluginRelease::Unversioned => None,
                    };
                changed = true;
                self.write_plugin_config(
                    target,
                    endpoint,
                    &document_revision,
                    ConfigMutation::PluginPackage {
                        binding: request.binding.clone(),
                        authored: Some(policy),
                    },
                )?;
            }
            if force || release_changed {
                self.finish_source_transaction(
                    &source,
                    source_endpoint.is_some(),
                    self.applications.lock(),
                    Ok(document_revision),
                )?;
            }
            self.applications.lock().view(&target.application_scope())
        };
        let inventory = if let Some(session_id) = session_id {
            self.session_plugin_inventory(session_id)
        } else {
            self.scoped_plugin_inventory(target, endpoint)
        }
        .map_err(|_| SettingsError::Committed)?;
        Ok(PluginRefreshResult {
            revision: inventory
                .refresh_source(&request.binding)
                .map(|(reference, _)| inventory.refresh_token(&request.binding, &reference))
                .ok_or(SettingsError::Committed)?,
            changed,
            settings_revision,
            desired_application: application
                .as_ref()
                .map(|application| application.desired.clone()),
            capability_unit: application
                .and_then(|application| application.units.get(&ApplyUnit::Capabilities).cloned()),
        })
    }
}

pub(crate) enum PluginRefreshError {
    Source(SettingsError),
    Session(super::super::SessionInputError),
}

impl From<SettingsError> for PluginRefreshError {
    fn from(error: SettingsError) -> Self {
        Self::Source(error)
    }
}

impl From<super::super::SessionInputError> for PluginRefreshError {
    fn from(error: super::super::SessionInputError) -> Self {
        Self::Session(error)
    }
}

fn plugin_page<T: serde::Serialize>(
    revision: &str,
    definitions: impl Iterator<Item = T>,
    cursor: Option<&str>,
) -> Result<(Vec<T>, Option<String>), SettingsError> {
    use sha2::{Digest, Sha256};
    let (offset, expected) = match cursor {
        None => (0, None),
        Some(value) => {
            let (hash, index) = value.split_once(':').ok_or(SettingsError::Invalid)?;
            let index = index.parse::<usize>().map_err(|_| SettingsError::Invalid)?;
            if index == 0 || hash.len() != 64 {
                return Err(SettingsError::Invalid);
            }
            (index, Some(hash))
        }
    };
    let mut hash = Sha256::new();
    hash.update(revision.as_bytes());
    let mut page = Vec::new();
    let mut more = false;
    for (index, item) in definitions.enumerate() {
        hash.update([0]);
        serde_json::to_writer(&mut hash, &item).map_err(|_| SettingsError::Invalid)?;
        if index < offset || more {
            continue;
        }
        page.push(item);
        if page.len() > 32 || !rustx_bounded_file::json_fits(&page, 65_536) {
            page.pop();
            if page.is_empty() {
                return Err(SettingsError::CatalogItemTooLarge);
            }
            more = true;
        }
    }
    let digest = format!("{:x}", hash.finalize());
    if expected.is_some_and(|value| value != digest || page.is_empty()) {
        return Err(SettingsError::CatalogExpired);
    }
    let next = more.then(|| format!("{digest}:{}", offset + page.len()));
    Ok((page, next))
}

#[test]
fn plugin_page_checks_the_whole_cut_and_delivers_the_tail() {
    let (page, cursor) = plugin_page("a", 0..33, None).unwrap();
    assert_eq!(page.len(), 32);
    let next = cursor.as_deref();
    assert_eq!(plugin_page("a", 0..33, next).unwrap(), (vec![32], None));
    assert!(matches!(
        plugin_page("a", 0..34, next),
        Err(SettingsError::CatalogExpired)
    ));
    assert!(matches!(
        plugin_page("b", 0..33, next),
        Err(SettingsError::CatalogExpired)
    ));
    assert!(matches!(
        plugin_page("a", std::iter::once("x".repeat(65_536)), None),
        Err(SettingsError::CatalogItemTooLarge)
    ));
}

pub(crate) fn is_plugin_config(mutation: &ConfigMutation) -> bool {
    matches!(
        mutation,
        ConfigMutation::PluginPackage { .. }
            | ConfigMutation::PluginMcpPolicy { .. }
            | ConfigMutation::PluginSkillSelected { .. }
    ) || matches!(mutation, ConfigMutation::SourceTools { id: crate::capabilities::ToolSourceId::Mcp(id), .. }
        if id.as_ref().starts_with(crate::tools::mcp::PLUGIN_MCP_NAMESPACE))
}

pub(crate) fn client_import(
    operation: &PluginDirectoryOperation,
) -> Option<(&Path, Option<&SessionId>)> {
    match operation {
        PluginDirectoryOperation::Import {
            source:
                PluginDirectorySource::Client {
                    workspace,
                    execution_session,
                    ..
                },
            ..
        } => Some((workspace, execution_session.as_ref())),
        _ => None,
    }
}
