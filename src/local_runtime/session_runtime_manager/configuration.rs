mod hook_editor;
mod hook_grant;
mod membership;
pub(crate) mod plugins;

use super::super::{configuration::application::BoundObservationMode, session::SessionId};
use super::Entry;
use super::SessionRuntimeManager;
use crate::runtime::driver::SessionDriver;
use std::sync::Arc;
use tokio::sync::watch;

pub(super) struct BoundCapture {
    session: SessionId,
    input: super::super::configuration::SessionConfigInput,
    endpoint: Arc<super::LocalExecutionEndpoint>,
    watch: Option<rustx_execution_server::ControlHandle>,
    mode: BoundObservationMode,
    ticket: u64,
    prefetched_python: Option<PrefetchedPython>,
}

#[derive(Default)]
struct BoundCaptureOutcome {
    retained: bool,
    published: bool,
}

fn creation_catalog_change(
    mutation: &super::super::configuration::settings::SourceMutation,
) -> Option<bool> {
    use super::super::configuration::settings::{ConfigMutation, SourceMutation};
    match mutation {
        SourceMutation::Config {
            mutation:
                ConfigMutation::Model { authored: None, .. }
                | ConfigMutation::Provider { authored: None, .. }
                | ConfigMutation::RestoreProvider { .. },
        } => Some(true),
        SourceMutation::Config {
            mutation:
                ConfigMutation::Model { .. }
                | ConfigMutation::Provider { .. }
                | ConfigMutation::RootModel { .. },
        } => Some(false),
        _ => None,
    }
}

struct PrefetchedPython {
    catalog: crate::runtime::resources::ManagedPythonCatalog,
    source_attempt: u64,
    settings_revision: u64,
}

impl SessionRuntimeManager {
    pub(crate) fn mcp_home(&self) -> &std::path::Path {
        &self.configuration.sources.home_directory
    }

    pub(super) fn prepare_runtime_catalog_observer(
        &self,
        resident: &std::sync::Arc<super::ResidentRuntime>,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let session = {
            let registry = self.registry.0.lock().expect("registry mutex");
            registry
                .by_session
                .iter()
                .find_map(|(session, conversation)| {
                    (conversation == resident.identity.conversation_id()).then(|| session.clone())
                })
        };
        let session = session?;
        let (runtime, lifecycle) = {
            let composition = resident.composition.lock().expect("composition mutex");
            let composition = composition.as_ref()?;
            (
                composition.runtime().clone(),
                composition.runtime().lifecycle(),
            )
        };
        let membership = self.membership_gate(&session, &runtime);
        let mut publications = runtime.runtime_catalog_publications();
        let admission = lifecycle
            .try_enter_preparation()
            .ok()?
            .into_resident_resource();
        let owner = self.clone();
        let incarnation = resident.identity.incarnation;
        #[cfg(test)]
        let start_gate = self
            .probe(resident.identity.conversation_id())
            .catalog_observer_start
            .lock()
            .expect("catalog observer test gate")
            .clone();
        let retained = (runtime, admission);
        Some(async move {
            let (runtime, _admission) = &retained;
            #[cfg(test)]
            if let Some(gate) = start_gate {
                tokio::task::block_in_place(|| gate.enter());
            }
            let prepare = owner.observe_membership(&session, incarnation, runtime, &membership);
            tokio::pin!(prepare);
            let mut observed = 0;
            loop {
                let changed = lifecycle.changed();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if !lifecycle.is_running() {
                    return;
                }
                let revision = *publications.borrow_and_update();
                if revision != observed {
                    observed = revision;
                    let owner = owner.clone();
                    let session = session.clone();
                    let runtime = runtime.clone();
                    if tokio::task::spawn_blocking(move || {
                        owner.rebase_runtime_catalog(&session, incarnation, &runtime);
                    })
                    .await
                    .is_err()
                    {
                        return;
                    }
                }
                tokio::select! {
                    () = &mut changed => {},
                    () = &mut prepare => return,
                    result = publications.changed() => if result.is_err() { return; },
                }
            }
        })
    }

    pub(in crate::local_runtime) fn resident_incarnation(
        &self,
        session: &SessionId,
    ) -> Option<super::RuntimeIncarnationId> {
        let registry = self.registry.0.lock().expect("registry mutex");
        registry
            .by_session
            .get(session)
            .and_then(|id| match registry.entries.get(id) {
                Some(super::Entry::Loaded(current)) => Some(current.identity.incarnation),
                _ => None,
            })
    }

    pub(super) fn is_current_resident(
        &self,
        session: &SessionId,
        incarnation: super::RuntimeIncarnationId,
    ) -> bool {
        self.resident_incarnation(session) == Some(incarnation)
    }

    pub(super) fn rebase_runtime_catalog(
        &self,
        session: &SessionId,
        incarnation: super::RuntimeIncarnationId,
        runtime: &SessionDriver,
    ) {
        let mut application = self.applications.lock();
        if !self.is_current_resident(session, incarnation) {
            return;
        }
        let revision = runtime.configuration_cut().binding_revision;
        #[cfg(test)]
        {
            let hook = self
                .registry
                .0
                .lock()
                .expect("registry mutex")
                .catalog_rebase_cut
                .take();
            if let Some(hook) = hook {
                tokio::task::block_in_place(|| hook.enter());
            }
        }
        if let Some(binding) = self
            .sessions
            .configuration_bindings
            .lock()
            .expect("Session configuration bindings")
            .get_mut(session)
            .filter(|binding| binding.binding_revision < revision)
        {
            binding.binding_revision = revision;
        }
        let queued = application.rebase_runtime_catalog(session.as_ref());
        if queued {
            self.applications.notify(&application);
        }
        drop(application);
        if queued {
            self.applications.run(self.clone());
        }
    }

    #[cfg(test)]
    pub(in crate::local_runtime) async fn configuration_catalog_gate(&self, session: &SessionId) {
        let Ok((node, _)) = self.sessions.catalog.lock().await.lineage(session, None) else {
            return;
        };
        let probe = self.probe(&node.conversation_id);
        probe.before_catalog_publication.park().await;
    }

    #[cfg(test)]
    pub(in crate::local_runtime) async fn configuration_test_gate(
        &self,
        session: &SessionId,
        publication: bool,
    ) -> bool {
        let node = self
            .sessions
            .catalog
            .lock()
            .await
            .lineage(session, None)
            .expect("test Session")
            .0;
        let probe = self.probe(&node.conversation_id);
        if publication {
            probe.before_configuration_publish.park().await;
            false
        } else {
            probe
                .configuration_preparations
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            probe.before_configuration_prepare.park().await;
            probe
                .fail_configuration_once
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        }
    }

    pub(crate) fn process_policy(&self) -> super::super::app_server_policy::AppServerPolicy {
        self.process_policy.read().expect("process policy").clone()
    }

    pub(crate) fn bind_process_policy(
        &self,
        policy: super::super::app_server_policy::AppServerPolicy,
    ) {
        self.environment.configure(&policy.environment_roots);
        *self.process_policy.write().expect("process policy") = policy;
    }

    pub(in crate::local_runtime) fn apply_process_limits(
        &self,
        desired: &super::super::app_server_policy::AppServerPolicy,
    ) -> bool {
        self.environment.configure(&desired.environment_roots);
        let mut actual = self.process_policy.write().expect("process policy");
        let restart = actual.shutdown_deadline_seconds != desired.shutdown_deadline_seconds;
        actual
            .environment_roots
            .clone_from(&desired.environment_roots);
        actual.max_connections = desired.max_connections;
        actual.max_external_attachments = desired.max_external_attachments;
        actual.max_resident_runtimes = desired.max_resident_runtimes;
        actual.idle_grace_seconds = desired.idle_grace_seconds;
        let mut registry = self.registry.0.lock().expect("registry mutex");
        registry.policy.max_resident_runtimes = desired.max_resident_runtimes;
        registry.policy.idle_grace = desired.idle_grace_seconds.duration();
        restart
    }

    pub(in crate::local_runtime) fn configuration_runtime(
        &self,
        id: &SessionId,
    ) -> Option<SessionDriver> {
        let resident = {
            let state = self.registry.0.lock().expect("registry mutex");
            state.by_session.get(id).and_then(|conversation| {
                match state.entries.get(conversation) {
                    Some(Entry::Loaded(resident)) => Some(resident.clone()),
                    _ => None,
                }
            })
        };
        resident.and_then(|resident| resident.shutdown_runtime())
    }

    fn refresh_reconciled_catalog(
        &self,
        session: &SessionId,
        incarnation: super::RuntimeIncarnationId,
    ) {
        let resident = {
            let state = self.registry.0.lock().expect("registry mutex");
            let Some(id) = state.by_session.get(session) else {
                return;
            };
            let Some(Entry::Loaded(resident)) = state.entries.get(id) else {
                return;
            };
            if resident.identity.incarnation != incarnation || state.fenced(id) {
                return;
            }
            Arc::clone(resident)
        };
        let retained = {
            let composition = resident.composition.lock().expect("composition mutex");
            let Some(composition) = composition.as_ref() else {
                return;
            };
            let runtime = composition.runtime();
            let Ok(admission) = runtime.lifecycle().try_enter_preparation() else {
                return;
            };
            (runtime.clone(), admission.into_resident_resource())
        };
        if retained.0.needs_mcp_refresh() {
            tokio::runtime::Handle::current().spawn(async move {
                let (runtime, _admission) = &retained;
                let _ = runtime.refresh_runtime_catalogs().await;
            });
        }
    }

    pub(in crate::local_runtime) fn configuration_preparation(
        &self,
        id: &SessionId,
    ) -> (
        Option<super::RuntimeIncarnationId>,
        Option<(
            SessionDriver,
            std::sync::Arc<crate::local_runtime::composition::LocalRuntimeResourceLoader>,
        )>,
    ) {
        let resident = {
            let state = self.registry.0.lock().expect("registry mutex");
            state.by_session.get(id).and_then(|conversation| {
                match state.entries.get(conversation) {
                    Some(Entry::Loaded(resident)) => Some(resident.clone()),
                    _ => None,
                }
            })
        };
        let Some(resident) = resident else {
            return (None, None);
        };
        let incarnation = Some(resident.identity.incarnation);
        let composition = resident.composition.lock().expect("composition mutex");
        let Some(composition) = composition.as_ref() else {
            return (incarnation, None);
        };
        if composition.runtime().lifecycle_state()
            != rustx_transcript::runtime::types::ConversationLifecycleState::Running
        {
            return (incarnation, None);
        }
        let prepared = composition
            .resource_loader()
            .map(|loader| (composition.runtime().clone(), std::sync::Arc::clone(loader)));
        (incarnation, prepared)
    }

    #[cfg(test)]
    pub(crate) async fn park_configuration_resident(&self) {
        let gate = self
            .registry
            .0
            .lock()
            .expect("registry mutex")
            .configuration_resident
            .clone();
        gate.park().await;
    }

    #[cfg(test)]
    pub(crate) fn configuration_host(
        &self,
        id: &SessionId,
    ) -> Option<crate::session_view::ViewHost> {
        let state = self.registry.0.lock().expect("registry mutex");
        let conversation = state.by_session.get(id)?;
        let Some(Entry::Loaded(resident)) = state.entries.get(conversation) else {
            return None;
        };
        resident
            .composition
            .lock()
            .expect("composition mutex")
            .as_ref()
            .map(|composition| composition.host().clone())
    }

    #[cfg(test)]
    pub(crate) async fn park_configuration_settlement(&self) {
        let gate = self
            .registry
            .0
            .lock()
            .expect("registry mutex")
            .configuration_settlement
            .clone();
        gate.park().await;
    }

    pub(crate) fn configuration_application(
        &self,
        id: &SessionId,
    ) -> Option<super::super::configuration::application::ConfigurationApplication> {
        self.applications.lock().view(id.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn effective_configuration_observation(
        &self,
        id: &SessionId,
    ) -> Option<super::super::configuration::settings::EffectiveConfiguration> {
        let application = self.applications.lock();
        let mut view =
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &self.configuration_runtime(id)?,
            )?;
        view.application = application.view(id.as_ref());
        view.process_bindings = Some(self.process_policy());
        Some(view)
    }

    pub(crate) fn source_repairs(&self) -> &super::super::configuration::repair::RepairLedger {
        self.configuration.repairs()
    }

    pub(crate) fn configuration_changes(&self) -> watch::Receiver<u64> {
        self.applications.subscribe()
    }

    pub(crate) fn next_configuration_application(
        &self,
        versions: &std::collections::BTreeMap<String, u64>,
    ) -> Option<super::super::configuration::application::ConfigurationApplication> {
        self.applications.lock().next_view(versions)
    }

    pub(crate) fn try_next_configuration_application(
        &self,
        versions: &std::collections::BTreeMap<String, u64>,
    ) -> super::super::configuration::application::ApplicationRead {
        use super::super::configuration::application::ApplicationRead;
        let Some(application) = self.applications.try_lock() else {
            return ApplicationRead::Busy;
        };
        ApplicationRead::Ready(application.next_view(versions))
    }

    pub(crate) async fn reconcile_configuration(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Result<
        super::super::configuration::application::ConfigurationApplication,
        SourceSettingsError,
    > {
        let owner = self.clone();
        let target = target.clone();
        tokio::spawn(async move {
            owner.coordinate_source(&target).await?;
            tokio::task::spawn_blocking(move || {
                owner
                    .applications
                    .lock()
                    .view(&target.application_scope())
                    .ok_or_else(|| {
                        SourceSettingsError::Source(
                            super::super::configuration::settings::SettingsError::Io(
                                std::io::Error::other("application scope view unavailable"),
                            ),
                        )
                    })
            })
            .await
            .map_err(|error| {
                SourceSettingsError::Source(
                    super::super::configuration::settings::SettingsError::Io(
                        std::io::Error::other(error.to_string()),
                    ),
                )
            })?
        })
        .await
        .map_err(|_| {
            SourceSettingsError::Source(
                super::super::configuration::settings::SettingsError::Committed,
            )
        })?
    }

    pub(super) async fn observe_source_change(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
    ) {
        let owner = self.clone();
        let target = target.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if target.workspace().is_some() || target.validate().is_err() {
                return;
            }
            owner.repair_user_source();
            let mut application = owner.applications.lock();
            let bound = owner.capture_source_consumers(&mut application, &target);
            owner.applications.notify(&application);
            drop(application);
            owner.applications.run(owner.clone());
            owner.capture_bound_consumers(bound);
        })
        .await;
    }

    async fn coordinate_source(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Result<(), SourceSettingsError> {
        let endpoint = self
            .workspace_source_endpoint(target)
            .await
            .map_err(SourceSettingsError::Source)?;
        let owner = self.clone();
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            let authored = endpoint.is_none();
            if authored {
                target.validate().map_err(SourceSettingsError::Source)?;
            }
            owner.repair_user_source();
            let mut application = owner.applications.lock();
            if let Some(endpoint) = &endpoint {
                owner.configuration.repair_bound_source(endpoint);
                owner.capture_registered_creation_source(&mut application, endpoint);
            }
            let bound = if authored {
                owner.capture_source_consumers(&mut application, &target)
            } else {
                owner.collect_configuration_consumers(&mut application, &target)
            };
            let sessions = owner
                .sessions
                .configuration_bindings
                .lock()
                .expect("Session configuration bindings")
                .iter()
                .filter(|(_, binding)| {
                    target
                        .workspace()
                        .is_none_or(|directory| directory == binding.input.cwd)
                })
                .map(|(session, _)| session.clone())
                .collect::<Vec<_>>();
            let recoveries = sessions
                .into_iter()
                .filter_map(|session| {
                    owner
                        .resident_incarnation(&session)
                        .map(|incarnation| (session, incarnation))
                })
                .collect::<Vec<_>>();
            owner.applications.notify(&application);
            drop(application);
            owner.applications.run(owner.clone());
            let bound_sessions = (!authored).then(|| {
                bound
                    .iter()
                    .map(|capture| capture.session.clone())
                    .collect::<Vec<_>>()
            });
            owner.capture_bound_consumers(bound);
            if let Some((sessions, directory)) = bound_sessions.as_deref().zip(target.workspace()) {
                let mut application = owner.applications.lock();
                application.record_bound_reconciliation(&target, directory, sessions);
                owner.applications.notify(&application);
            }
            for (session, incarnation) in recoveries {
                owner.refresh_reconciled_catalog(&session, incarnation);
            }
            Ok(())
        })
        .await
        .map_err(|error| {
            SourceSettingsError::Source(super::super::configuration::settings::SettingsError::Io(
                std::io::Error::other(error.to_string()),
            ))
        })?
    }

    pub(super) fn repair_user_source(&self) {
        use super::super::configuration::{repair::RepairOutcome, settings::SourceTarget};
        let target = SourceTarget::User;
        let Ok(scope) = self.configuration.admit_repair_scope(&target) else {
            return;
        };
        let mut application = self.applications.lock();
        if self.configuration.repair_source(&target, &scope) == RepairOutcome::Committed {
            let bound = self.capture_source_consumers(&mut application, &target);
            self.applications.notify(&application);
            drop(application);
            self.applications.run(self.clone());
            self.capture_bound_consumers(bound);
        }
    }

    pub(super) fn repair_bound_workspace(&self, endpoint: &super::LocalExecutionEndpoint) {
        use super::super::configuration::{repair::RepairOutcome, settings::SourceTarget};
        if endpoint.workspace_registration_id().is_none() {
            return;
        }
        let mut application = self.applications.lock();
        if self.configuration.repair_bound_source(endpoint) == RepairOutcome::Committed {
            let target = SourceTarget::Workspace {
                directory: endpoint.workspace().to_path_buf(),
            };
            let bound = self.collect_configuration_consumers(&mut application, &target);
            self.applications.notify(&application);
            drop(application);
            self.applications.run(self.clone());
            self.capture_bound_consumers(bound);
        }
    }

    pub(super) fn capture_source_consumers(
        &self,
        application: &mut super::super::configuration::application::ApplicationState,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Vec<BoundCapture> {
        let captured = self.configuration.capture_source_settings(target);
        let revision = captured.as_ref().ok().map(|(_, revision)| revision.clone());
        let process = captured
            .as_ref()
            .ok()
            .and_then(|(settings, _)| settings.user.authored.as_ref())
            .map(|document| document.app_server.clone().unwrap_or_default())
            .ok_or_else(|| "User process policy source is invalid or unreadable".into())
            .and_then(|policy| policy.validate().map(|()| policy));
        application.capture_source(target, revision, process);
        for endpoint in self.workspace_source_observations() {
            if application.registered_creation_source(&endpoint).is_some() {
                self.capture_registered_creation_source(application, &endpoint);
            }
        }
        self.collect_configuration_consumers(application, target)
    }

    fn capture_registered_creation_source(
        &self,
        application: &mut super::super::configuration::application::ApplicationState,
        endpoint: &Arc<super::LocalExecutionEndpoint>,
    ) {
        let Some(lane) = endpoint.control() else {
            return;
        };
        let input =
            super::super::configuration::SessionConfigInput::new(endpoint.workspace().into());
        let capture = self.configuration.capture_session_application(
            &input,
            &self.credentials,
            Some(endpoint),
        );
        endpoint.with_live_control_lane(&lane, || {
            application.record_registered_source(endpoint, capture);
        });
    }

    fn collect_configuration_consumers(
        &self,
        application: &mut super::super::configuration::application::ApplicationState,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Vec<BoundCapture> {
        let retained: Vec<_> = self
            .sessions
            .configuration_bindings
            .lock()
            .expect("Session configuration bindings")
            .iter()
            .filter(|(_, binding)| {
                target
                    .workspace()
                    .is_none_or(|directory| directory.as_os_str() == binding.input.cwd.as_os_str())
            })
            .map(|(session, binding)| (session.clone(), binding.input.clone()))
            .collect();
        if retained.is_empty() {
            return Vec::new();
        }
        let inputs: Vec<_> = {
            let catalog = self.sessions.catalog.blocking_lock();
            retained
                .into_iter()
                .filter_map(|(session, mut input)| {
                    let (_, settings) = catalog.lineage(&session, None).ok()?;
                    input.authoring = settings.input().authoring;
                    Some((session, input))
                })
                .collect()
        };
        let mut bound = Vec::new();
        for (session, input) in inputs {
            application.cancel_bound_capture(&session);
            match self.configuration_endpoint(&session) {
                Ok(None) => {}
                Ok(Some(endpoint)) => {
                    let ticket = application.begin_bound_capture(session.clone());
                    bound.push(BoundCapture {
                        session,
                        input,
                        endpoint,
                        watch: None,
                        mode: BoundObservationMode::Explicit,
                        ticket,
                        prefetched_python: None,
                    });
                }
                Err(error) => {
                    application.capture_bound_source(
                        session.to_string(),
                        &input.cwd,
                        Err(error.to_string()),
                    );
                }
            }
        }
        bound
    }

    #[cfg(test)]
    pub(super) fn observe_bound_source(
        &self,
        session: &SessionId,
        endpoint: &Arc<super::LocalExecutionEndpoint>,
        watch: rustx_execution_server::ControlHandle,
        native_change: bool,
    ) -> bool {
        self.observe_bound_source_selective(session, endpoint, watch, native_change, false)
    }

    pub(super) fn observe_bound_source_selective(
        &self,
        session: &SessionId,
        endpoint: &Arc<super::LocalExecutionEndpoint>,
        watch: rustx_execution_server::ControlHandle,
        native_change: bool,
        preserve_python: bool,
    ) -> bool {
        let mut application = self.applications.lock();
        if !self
            .execution
            .configuration_endpoint(session)
            .ok()
            .flatten()
            .is_some_and(|current| {
                Arc::ptr_eq(endpoint, &current)
                    && current
                        .control()
                        .is_some_and(|current| current.same_pair(&watch))
            })
        {
            return false;
        }
        let Some((input, settings_revision)) = self.bound_watch_input_with_revision(session) else {
            return false;
        };
        let prefetched_python = if preserve_python {
            application
                .latest_bound_source(session.as_str())
                .filter(|(source, _)| {
                    source.input.authoring == input.authoring
                        && source.managed_python.discovery_diagnostics.is_empty()
                })
                .map(|(source, source_attempt)| PrefetchedPython {
                    catalog: source.managed_python.clone(),
                    source_attempt,
                    settings_revision,
                })
        } else {
            None
        };
        if native_change && endpoint.workspace_registration_id().is_some() {
            self.configuration.repair_bound_source(endpoint);
        }
        let ticket = application.begin_bound_capture(session.clone());
        drop(application);
        self.capture_bound_consumers(vec![BoundCapture {
            session: session.clone(),
            input,
            endpoint: endpoint.clone(),
            watch: Some(watch),
            mode: if native_change {
                BoundObservationMode::NativeHint
            } else {
                BoundObservationMode::Recheck
            },
            ticket,
            prefetched_python,
        }])
        .retained
    }

    fn bound_watch_input(
        &self,
        session: &SessionId,
    ) -> Option<super::super::configuration::SessionConfigInput> {
        self.bound_watch_input_with_revision(session)
            .map(|(input, _)| input)
    }

    fn bound_watch_input_with_revision(
        &self,
        session: &SessionId,
    ) -> Option<(super::super::configuration::SessionConfigInput, u64)> {
        let mut input = self
            .sessions
            .configuration_bindings
            .lock()
            .expect("Session configuration bindings")
            .get(session)?
            .input
            .clone();
        let catalog = self.sessions.catalog.blocking_lock();
        let (_, settings) = catalog.lineage(session, None).ok()?;
        let revision = catalog.settings_revision(session).ok()?;
        input.authoring = settings.input().authoring;
        Some((input, revision))
    }

    pub(super) fn observe_incomplete_bound_python(
        &self,
        session: &SessionId,
        endpoint: &Arc<super::LocalExecutionEndpoint>,
        watch: rustx_execution_server::ControlHandle,
        incomplete: &std::collections::BTreeSet<
            rustx_declarations::capabilities::source::ToolSourceId,
        >,
    ) -> bool {
        let same_binding = || {
            self.execution
                .configuration_endpoint(session)
                .ok()
                .flatten()
                .is_some_and(|current| {
                    Arc::ptr_eq(endpoint, &current)
                        && current
                            .control()
                            .is_some_and(|current| current.same_pair(&watch))
                })
        };
        let mut application = self.applications.lock();
        if !same_binding() {
            return false;
        }
        let Some((source, source_attempt)) = application.latest_bound_source(session.as_str())
        else {
            let Some(input) = self.bound_watch_input(session) else {
                return false;
            };
            let Some(ticket) = application.try_begin_bound_capture(session) else {
                return false;
            };
            drop(application);
            return self
                .capture_bound_consumers(vec![BoundCapture {
                    session: session.clone(),
                    input,
                    endpoint: endpoint.clone(),
                    watch: Some(watch),
                    mode: BoundObservationMode::Recheck,
                    ticket,
                    prefetched_python: None,
                }])
                .published;
        };
        let input = source.input.clone();
        let retained_python = source.managed_python.clone();
        let settings_revision = {
            let catalog = self.sessions.catalog.blocking_lock();
            let Ok((_, settings)) = catalog.lineage(session, None) else {
                return false;
            };
            let Ok(revision) = catalog.settings_revision(session) else {
                return false;
            };
            let authoring = settings.input().authoring;
            if input.authoring != authoring {
                return false;
            }
            revision
        };
        let Some(ticket) = application.try_begin_bound_capture(session) else {
            return false;
        };
        drop(application);
        #[cfg(test)]
        self.configuration
            .test_hooks
            .reach("before_bound_python_fallback_read");
        let Some(updated_python) =
            crate::local_runtime::managed_python_resources::recapture_bound_subset(
                endpoint,
                &retained_python,
                incomplete,
                &self.configuration.resource_io,
            )
        else {
            self.applications
                .lock()
                .finish_bound_capture(session, ticket);
            return false;
        };
        self.capture_bound_consumers(vec![BoundCapture {
            session: session.clone(),
            input,
            endpoint: endpoint.clone(),
            watch: Some(watch),
            mode: BoundObservationMode::Recheck,
            ticket,
            prefetched_python: Some(PrefetchedPython {
                catalog: updated_python,
                source_attempt,
                settings_revision,
            }),
        }])
        .published
    }

    fn bound_capture_baseline_current(
        &self,
        application: &super::super::configuration::application::ApplicationState,
        session: &SessionId,
        baseline: Option<(u64, u64)>,
    ) -> bool {
        baseline.is_none_or(|(attempt, settings_revision)| {
            application
                .latest_bound_source(session.as_str())
                .map(|(_, attempt)| attempt)
                == Some(attempt)
                && self
                    .sessions
                    .catalog
                    .blocking_lock()
                    .settings_revision(session)
                    .ok()
                    == Some(settings_revision)
        })
    }

    fn capture_bound_consumers(&self, bound: Vec<BoundCapture>) -> BoundCaptureOutcome {
        self.capture_consumers(bound, None)
    }

    #[allow(clippy::too_many_lines)]
    fn capture_consumers(
        &self,
        bound: Vec<BoundCapture>,
        approval: Option<(&str, &str)>,
    ) -> BoundCaptureOutcome {
        let mut outcome = BoundCaptureOutcome::default();
        for BoundCapture {
            session,
            input,
            endpoint,
            watch,
            mode,
            ticket,
            prefetched_python,
        } in bound
        {
            #[cfg(test)]
            self.configuration
                .test_hooks
                .reach("before_bound_source_read");
            let (python, baseline) = prefetched_python.map_or((None, None), |prefetched| {
                (
                    Some(prefetched.catalog),
                    Some((prefetched.source_attempt, prefetched.settings_revision)),
                )
            });
            #[cfg(all(test, target_os = "linux"))]
            let watched = watch.is_some();
            let lane = watch.or_else(|| endpoint.control());
            let mut reads = super::super::configuration::application::BoundSourceReads::default();
            let membership = self
                .applications
                .lock()
                .membership_clocks(endpoint.workspace());
            let membership_cut = || {
                membership
                    .each_ref()
                    .map(|clock| clock.load(std::sync::atomic::Ordering::Acquire))
            };
            let before = membership_cut();
            let updated = approval.and_then(|(old, new)| {
                let application = self.applications.lock();
                let (previous, _) = application.latest_bound_source(session.as_str())?;
                if previous.input.authoring != input.authoring {
                    return None;
                }
                let previous = previous.clone();
                let mut observed = application
                    .bound_source_reads(session.as_str(), lane.as_ref()?)?
                    .clone();
                drop(application);
                let capture = self
                    .configuration
                    .capture_approval(&previous, &endpoint, old, new)?;
                observed
                    .documents
                    .insert(input.cwd.join("rustx.toml"), new.into());
                reads = observed;
                Some(capture)
            });
            let mut capture = if let Some(updated) = updated {
                Ok(updated)
            } else {
                self.configuration.capture_session_application_with_python(
                    &input,
                    &self.credentials,
                    Some(&endpoint),
                    python,
                    &mut reads,
                )
            };
            #[cfg(all(test, target_os = "linux"))]
            if watched {
                self.configuration.test_hooks.reach("bound_watch_captured");
            }
            let mut application = self.applications.lock();
            if !application.finish_bound_capture(&session, ticket) || before != membership_cut() {
                continue;
            }
            self.observe_membership_documents(
                &mut application,
                endpoint.workspace(),
                &reads.documents,
            );
            if !self.bound_capture_baseline_current(&application, &session, baseline) {
                continue;
            }
            let binding = self
                .sessions
                .configuration_bindings
                .lock()
                .expect("Session configuration bindings");
            let Some(retained) = binding.get(&session) else {
                continue;
            };
            if !self
                .execution
                .configuration_endpoint(&session)
                .ok()
                .flatten()
                .is_some_and(|current| Arc::ptr_eq(&current, &endpoint))
            {
                continue;
            }
            if capture.is_ok() && endpoint.control().is_none() {
                capture = Err(
                    "Workspace configuration unavailable: the Execution Client disconnected".into(),
                );
            }
            if let Ok(capture) = &mut capture
                && let Ok(context) = &mut capture.context
            {
                context.input.model.clone_from(&retained.input.model);
            }
            drop(binding);
            if let Ok(capture) = &capture
                && let Ok(context) = &capture.context
                && let Some(runtime) = self.configuration_runtime(&session)
            {
                let observed =
                    super::super::composition::session_mcp_bindings(context, &self.credentials)
                        .unwrap_or_default();
                runtime.capability().revoke_changed_mcp_bindings(&observed);
            }
            let creation_capture = (endpoint.workspace_registration_id().is_some()
                && input.authoring.is_empty())
            .then(|| capture.clone());
            let scope = session.to_string();
            #[cfg(test)]
            self.configuration
                .test_hooks
                .reach("before_bound_source_publication");
            let observed = if let Some(lane) = lane {
                endpoint.with_live_control_lane(&lane, || {
                    let published = application.publish_bound_observation(
                        scope.clone(),
                        &input.cwd,
                        capture,
                        reads,
                        lane.clone(),
                        mode,
                    );
                    if published && let Some(capture) = creation_capture {
                        application.record_registered_source(&endpoint, capture);
                        application.allow_registered_publication(scope, &input.cwd);
                    }
                    published
                })
            } else {
                endpoint.with_open_dispatch(|| {
                    application.capture_bound_source(scope, &input.cwd, capture);
                    true
                })
            };
            let Some(published) = observed else {
                continue;
            };
            outcome.retained = true;
            if !published {
                continue;
            }
            self.applications.notify(&application);
            drop(application);
            self.applications.run(self.clone());
            outcome.published = true;
        }
        outcome
    }

    pub(crate) async fn hook_catalog(
        &self,
        target: super::super::configuration::settings::SourceTarget,
        endpoint: Option<Arc<super::LocalExecutionEndpoint>>,
        session: Option<&SessionId>,
    ) -> Result<Vec<crate::runtime::hooks::CatalogRule>, SourceSettingsError> {
        let manager = self.clone();
        let runtime = session.and_then(|id| {
            let registry = self.registry.0.lock().expect("registry mutex");
            registry.by_session.get(id).and_then(|conversation| {
                match registry.entries.get(conversation) {
                    Some(super::Entry::Loaded(known)) => known.try_observation_runtime(),
                    _ => None,
                }
            })
        });
        let workspace = target.workspace().map(std::path::Path::to_path_buf);
        let (mut rows, grants) = tokio::task::spawn_blocking(move || {
            manager
                .configuration
                .hook_catalog(&target, endpoint.as_deref())
                .map_err(SourceSettingsError::Source)
        })
        .await
        .map_err(|_| {
            SourceSettingsError::Source(
                super::super::configuration::settings::SettingsError::Committed,
            )
        })??;
        if let (Some(workspace), Some(runtime)) = (workspace, runtime)
            && let Some(hooks) = runtime.tool_runtime().hooks.as_ref()
        {
            hooks.project_authorization(&mut rows, &workspace, &grants);
        }
        Ok(rows)
    }

    pub(in crate::local_runtime) async fn workspace_source_endpoint(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Result<
        Option<Arc<super::LocalExecutionEndpoint>>,
        super::super::configuration::settings::SettingsError,
    > {
        use super::super::configuration::settings::SettingsError;
        let Some(path) = target.workspace() else {
            return Ok(None);
        };
        let registration = self
            .registered_workspace(path)
            .map_err(SettingsError::Io)?
            .ok_or(SettingsError::ExecutionUnavailable)?;
        let context = self
            .workspace_observation(registration.id)
            .await
            .map_err(SettingsError::Io)?;
        context.endpoint().map(Some).map_err(SettingsError::Io)
    }

    pub(crate) async fn template_workflow_setup(
        &self,
        id: uuid::Uuid,
        files: &[String],
    ) -> Vec<String> {
        use super::super::configuration::{SessionConfigInput, settings::SettingsError};
        use crate::runtime::agent_profile::AgentProfileDiagnostic;
        use {
            crate::runtime::workflow::{WorkflowAdmission, WorkflowDependencyFailure},
            rustx_transcript::runtime::workflow::WorkflowId,
        };
        let names: Vec<_> = files
            .iter()
            .filter_map(|file| {
                file.strip_prefix(".agents/workflows/")?
                    .strip_suffix(".yaml")
                    .map(str::to_owned)
            })
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        let unavailable = || vec!["Workflow dependency inspection unavailable".to_owned()];
        let Ok(observation) = self.workspace_observation(id).await else {
            return unavailable();
        };
        let Ok(endpoint) = observation.endpoint() else {
            return unavailable();
        };
        let owner = self.clone();
        Self::blocking(move || {
            let input = SessionConfigInput::new(endpoint.workspace().to_owned());
            let context = owner
                .configuration
                .capture_workspace_application(&input, &endpoint)
                .and_then(|capture| capture.context)
                .map_err(|_| SettingsError::Invalid)?;
            let mut missing = Vec::new();
            for name in names {
                let Some(entry) = WorkflowId::parse(&name)
                    .ok()
                    .and_then(|id| context.workflows.entries().get(&id))
                else {
                    missing.push(format!("{name} · check the workflow definition"));
                    continue;
                };
                let WorkflowAdmission::Disabled(diagnostics) = &entry.admission else {
                    continue;
                };
                for diagnostic in diagnostics.iter().filter(|item| !item.is_unprepared()) {
                    let diagnostic = diagnostic.redacted();
                    let reason = match diagnostic.reason {
                        WorkflowDependencyFailure::Agent(
                            AgentProfileDiagnostic::AgentUnavailable { name },
                        ) => format!("Missing agent {name}"),
                        WorkflowDependencyFailure::Tool(error) => error.to_string(),
                        WorkflowDependencyFailure::Model { reason } => reason,
                        WorkflowDependencyFailure::Agent(_) => "Check agent configuration".into(),
                        _ => "Check tool availability and permissions".into(),
                    };
                    missing.push(format!("{name} · {} · {reason}", diagnostic.path));
                }
            }
            Ok(missing)
        })
        .await
        .unwrap_or_else(|_| unavailable())
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn read_registered_workspace_settings(
        &self,
        id: uuid::Uuid,
        approval_revision: Option<String>,
    ) -> Result<super::super::configuration::settings::SourceSettings, SourceSettingsError> {
        use super::super::configuration::settings::{
            self, SessionModelsView, SettingsError, SourceTarget,
        };
        let owner = self.clone();
        let observation = self
            .workspace_observation(id)
            .await
            .map_err(|error| SourceSettingsError::Source(SettingsError::Io(error)))?;
        let endpoint = observation
            .endpoint()
            .map_err(|error| SourceSettingsError::Source(SettingsError::Io(error)))?;
        Self::blocking(move || {
            let directory = endpoint.workspace().to_path_buf();
            let target = SourceTarget::Workspace {
                directory: directory.clone(),
            };
            let mut result = owner
                .configuration
                .read_source_settings(&SourceTarget::User)?;
            let snapshot = endpoint
                .workspace_document(std::path::Path::new("rustx.toml"))
                .map_err(SettingsError::Io)?;
            result.workspace = Some(settings::view(
                directory.join("rustx.toml"),
                snapshot
                    .document
                    .as_ref()
                    .map(|(bytes, _)| bytes.as_slice()),
                true,
            ));
            let mcp = super::super::configuration::capture::read_bound_mcp(&endpoint)
                .map_err(SettingsError::Io)?;
            result.workspace_mcp = Some(settings::mcp_document_view(
                directory.join(".agents/mcp.toml"),
                mcp.as_deref(),
            ));
            result.workspace_resource_root = Some(directory.join(".agents"));
            result
                .agents
                .extend(settings::bound_agent_views(&endpoint)?);
            result.target = target.clone();
            (
                result.repair_sequence,
                result.user_repair,
                result.workspace_repair,
            ) = owner.configuration.repairs().snapshot(&target);
            result.workspace_guidance = Some(
                super::super::configuration::UserConfigManager::guidance_view(
                    directory.join("AGENTS.md"),
                    endpoint
                        .workspace_document(std::path::Path::new("AGENTS.md"))
                        .map(|snapshot| snapshot.document.map(|(bytes, _)| bytes)),
                ),
            );
            result.process_bindings = Some(owner.process_policy());
            result.application = owner.applications.lock().view(&target.application_scope());
            result.resolved = None;
            result.provenance.clear();
            result.prospective_approval_mode = None;
            result.prospective_resources = None;
            let credentials = &owner.credentials;
            let input = super::super::configuration::SessionConfigInput::new(directory);
            let confirmed = approval_revision.as_deref().and_then(|revision| {
                if result.workspace.as_ref()?.revision != revision {
                    return None;
                }
                let previous = owner
                    .applications
                    .lock()
                    .registered_desired_source(&endpoint)?
                    .clone();
                // The settings panel has already read the physical agent documents.
                // Compare both membership and contents, including shadowed user agents.
                let agent_count = previous
                    .role_sources
                    .values()
                    .map(|source| 1 + usize::from(source.overridden.is_some()))
                    .sum::<usize>();
                if result.agents.len() != agent_count
                    || result.agents.iter().any(|agent| {
                        previous.source_revisions.get(&agent.source.path)
                            != Some(&agent.source.revision)
                    })
                {
                    return None;
                }
                owner
                    .configuration
                    .confirm_approval(&previous, &endpoint, revision)
            });
            let capture = confirmed
                .map_or_else(
                    || {
                        owner.configuration.capture_session_application(
                            &input,
                            credentials,
                            Some(&endpoint),
                        )
                    },
                    Ok,
                )
                .and_then(|captured| captured.context);
            let available = owner
                .applications
                .lock()
                .registered_creation_source(&endpoint)
                .cloned();
            let catalog =
                |capture: &super::super::configuration::ProspectiveSessionConfig| {
                    let model =
                        capture.config.agent.model.clone().ok_or(
                            super::super::configuration::application::NO_CONVERSATION_MODEL,
                        )?;
                    let catalog = capture
                        .models
                        .resolve(credentials)
                        .map_err(|error| error.to_string())?;
                    let catalog = crate::model::invocation::ModelBindingRegistry::new(catalog)
                        .map_err(|error| error.to_string())?
                        .catalog_view();
                    Ok::<_, String>(SessionModelsView::Available {
                        catalog,
                        default_model: Box::new(model),
                    })
                };
            let models = available.as_ref().map_or_else(
                || {
                    let capture = capture.as_ref().map_err(String::clone)?;
                    super::super::configuration::application::ApplicationState::validate_default(
                        capture,
                        credentials,
                    )?;
                    capture.validate_resource_authority()?;
                    catalog(capture)
                },
                catalog,
            );
            match capture {
                Ok(capture) => {
                    result.resolved = Some(settings::redact(capture.effective));
                    result.provenance = capture.provenance;
                    result.prospective_approval_mode = Some(capture.config.approval_mode);
                    result.prospective_resources = Some(capture.inspection);
                    result.prospective_diagnostic = None;
                    result.resource_revisions.extend(capture.source_revisions);
                }
                Err(error) => result.prospective_diagnostic = Some(error),
            }
            result.session_models = Some(
                models.unwrap_or_else(|diagnostic| SessionModelsView::Unavailable { diagnostic }),
            );
            Ok(result)
        })
        .await
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn write_registered_workspace_settings(
        &self,
        id: uuid::Uuid,
        expected: String,
        mutation: super::super::configuration::settings::SourceMutation,
    ) -> Result<super::super::configuration::observation::SourceWriteReceipt, SourceSettingsError>
    {
        use super::super::configuration::{
            capture::parse_layer,
            settings::{self, ConfigMutation, SettingsError, SourceMutation, SourceTarget},
        };
        use crate::local_runtime::plugin_management::directory;
        use std::path::Path;
        let observation = self
            .workspace_observation(id)
            .await
            .map_err(|error| SourceSettingsError::Source(SettingsError::Io(error)))?;
        let endpoint = observation
            .endpoint()
            .map_err(|error| SourceSettingsError::Source(SettingsError::Io(error)))?;
        let owner = self.clone();
        Self::blocking(move || {
            let target = SourceTarget::Workspace {
                directory: endpoint.workspace().to_path_buf(),
            };
            if let SourceMutation::ResourceTransfer {
                from,
                operation,
                resource,
            } = mutation
            {
                let result = owner
                    .configuration
                    .transfer_bound_resource(&endpoint, from, operation, &resource, &expected);
                let mut application = owner.applications.lock();
                let publish = result.is_ok() || matches!(&result, Err(SettingsError::Committed));
                let mut consumers = Vec::new();
                if publish {
                    if from == target.scope() || operation == settings::TransferOperation::Move {
                        consumers.extend(
                            owner.capture_source_consumers(&mut application, &SourceTarget::User),
                        );
                    } else {
                        consumers.extend(
                            owner.collect_configuration_consumers(&mut application, &target),
                        );
                    }
                    owner.applications.notify(&application);
                }
                drop(application);
                if publish {
                    owner.applications.run(owner.clone());
                    owner.capture_bound_consumers(consumers);
                }
                return result.map(|revision| {
                    super::super::configuration::observation::SourceWriteReceipt {
                        revision,
                        configuration_revision: owner
                            .applications
                            .lock()
                            .view(&target.application_scope())
                            .map(|view| view.version),
                    }
                });
            }
            if let SourceMutation::SkillDisplay {
                name,
                authored,
                upload,
            } = mutation
            {
                return super::super::skill_management::write_bound_display(
                    &owner.configuration,
                    &endpoint,
                    &name,
                    &expected,
                    authored,
                    upload.as_ref(),
                )
                .map(|revision| {
                    super::super::configuration::observation::SourceWriteReceipt {
                        revision,
                        configuration_revision: owner
                            .applications
                            .lock()
                            .view(&target.application_scope())
                            .map(|view| view.version),
                    }
                });
            }
            if let SourceMutation::SkillPaused { name, paused } = mutation {
                let result = owner.configuration.set_skill_paused(
                    &target,
                    Some(&endpoint),
                    &name,
                    &expected,
                    paused,
                );
                return owner.finish_source_transaction(
                    &target,
                    true,
                    owner.applications.lock(),
                    result,
                );
            }
            if let SourceMutation::SkillDelete { name } = mutation {
                let result = super::super::skill_management::delete_bound_skill(
                    &owner.configuration,
                    &endpoint,
                    &name,
                    &expected,
                );
                return owner.finish_source_transaction(
                    &target,
                    true,
                    owner.applications.lock(),
                    result,
                );
            }
            let resource_file;
            let file = match &mutation {
                SourceMutation::Config { .. } | SourceMutation::RepairConfig { .. } => {
                    Path::new("rustx.toml")
                }
                SourceMutation::WorkspaceGuidance { .. } => Path::new("AGENTS.md"),
                SourceMutation::Mcp { .. } => Path::new(".agents/mcp.toml"),
                SourceMutation::Agent { name, .. } if name.is_builtin() => {
                    return Err(SettingsError::Invalid);
                }
                SourceMutation::Agent { name, .. } => {
                    resource_file = std::path::PathBuf::from(format!(".agents/agents/{name}.md"));
                    &resource_file
                }
                SourceMutation::Workflow { id, .. } => {
                    resource_file =
                        std::path::PathBuf::from(format!(".agents/workflows/{id}.yaml"));
                    &resource_file
                }
                _ => return Err(SettingsError::Invalid),
            };
            let path = endpoint.workspace().join(file);
            let byte_limit = if matches!(mutation, SourceMutation::Workflow { .. }) {
                crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64
            } else {
                rustx_bounded_file::MAX_RESOURCE_BYTES
            };
            let source = endpoint
                .workspace_document_with_limit(file, byte_limit)
                .map_err(directory::source_io)?;
            let bytes = source.document.as_ref().map(|(bytes, _)| bytes.as_slice());
            let current = super::super::settings::revision(bytes);
            if current != expected {
                return Err(directory::conflict(&target, &expected, &current));
            }
            let approval = matches!(
                mutation,
                SourceMutation::Config {
                    mutation: ConfigMutation::Approval { .. }
                }
            );
            let publish_catalog = creation_catalog_change(&mutation);
            let authors_config = file == Path::new("rustx.toml");
            let mcp_id = match &mutation {
                SourceMutation::Mcp { id, .. } => Some(id.clone()),
                _ => None,
            };
            let mut staged = None;
            let candidate = match mutation {
                SourceMutation::Config {
                    mutation: ConfigMutation::AppServer { .. },
                } => return Err(SettingsError::Invalid),
                SourceMutation::Config { mutation } => {
                    let mut layer = parse_layer(&path, bytes.unwrap_or_default(), true)
                        .map_err(|_| SettingsError::Invalid)?;
                    super::super::configuration::semantics::source_semantics(&layer)
                        .map_err(|_| SettingsError::Invalid)?;
                    if !settings::apply(&mut layer, mutation)? {
                        return owner.finish_source_transaction(
                            &target,
                            true,
                            owner.applications.lock(),
                            Ok(current),
                        );
                    }
                    Some(settings::encode(layer)?)
                }
                SourceMutation::WorkspaceGuidance { document } => document.map(String::into_bytes),
                SourceMutation::RepairConfig { document } => {
                    Some(settings::repair_candidate(&path, bytes, &document, true)?)
                }
                SourceMutation::Mcp { id, authored }
                    if !id
                        .as_str()
                        .starts_with(crate::tools::mcp::names::PLUGIN_MCP_NAMESPACE) =>
                {
                    if bytes.is_none() && authored.is_none() {
                        return owner.finish_source_transaction(
                            &target,
                            true,
                            owner.applications.lock(),
                            Ok(current),
                        );
                    }
                    let (candidate, account) = settings::prepare_mcp(
                        bytes,
                        id,
                        authored,
                        owner.mcp_home(),
                        Some(&endpoint),
                    )?;
                    staged = account;
                    Some(candidate)
                }
                SourceMutation::Agent { name, authored } => authored
                    .as_ref()
                    .map(|profile| settings::agent_candidate(&name, &path, profile))
                    .transpose()?,
                SourceMutation::Workflow { id, edit } => {
                    super::super::workflow_authoring::candidate_from_source(
                        &id,
                        edit,
                        bytes,
                        &path,
                        target.scope(),
                        |name| {
                            Ok(endpoint
                                .workspace_document_with_limit(
                                    &file.with_file_name(name),
                                    byte_limit,
                                )
                                .map_err(directory::source_io)?
                                .document
                                .map(|(bytes, _)| bytes))
                        },
                    )?
                }
                _ => return Err(SettingsError::Invalid),
            };
            if candidate
                .as_ref()
                .is_some_and(|bytes| bytes.len() as u64 > byte_limit)
            {
                if let Some(account) = staged {
                    let _ = account.retire();
                }
                return Err(SettingsError::Invalid);
            }
            let original = source
                .document
                .as_ref()
                .map(|(_, stamp)| stamp.revision.as_str());
            #[cfg(test)]
            owner.configuration.test_hooks.reach("before_publication");
            let write = match (candidate.as_deref(), original) {
                (Some(bytes), _) => endpoint
                    .write_workspace_document(&path, bytes, original)
                    .map(|_| ()),
                (None, Some(original)) => endpoint.remove_workspace_document(&path, original),
                (None, None) => Ok(()),
            }
            .map(|()| super::super::settings::revision(candidate.as_deref()))
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    let observed = endpoint
                        .workspace_document_with_limit(file, byte_limit)
                        .map_err(directory::source_io)?;
                    let actual = super::super::settings::revision(
                        observed
                            .document
                            .as_ref()
                            .map(|(bytes, _)| bytes.as_slice()),
                    );
                    return Err(directory::conflict(&target, &expected, &actual));
                }
                Err(directory::source_io(error))
            });
            if let Some(account) = staged
                && write.is_err()
                && !matches!(write, Err(SettingsError::Committed))
            {
                account.retire().map_err(|_| SettingsError::Invalid)?;
            }
            let mut application = owner.applications.lock();
            if write.is_ok() || matches!(write, Err(SettingsError::Committed)) {
                if let Some(id) = &mcp_id
                    && candidate.as_deref() != bytes
                {
                    owner.configuration.invalidate_mcp_catalog(&target, id);
                    crate::mcp_oauth::retire_changed(
                        owner.mcp_home(),
                        id,
                        bytes,
                        candidate.as_deref(),
                        Some(&endpoint),
                    )
                    .map_err(|_| SettingsError::Committed)?;
                }
                if authors_config && write.is_ok() {
                    owner.configuration.repair_bound_source(&endpoint);
                }
                if approval
                    && let Ok(revision) = &write
                    && let Some(previous) = application.registered_creation_source(&endpoint)
                    && let Some(updated) = owner
                        .configuration
                        .capture_approval(previous, &endpoint, &current, revision)
                    && let Some(lane) = endpoint.control()
                    && endpoint
                        .with_live_control_lane(&lane, || {
                            application.record_registered_source(&endpoint, Ok(updated));
                        })
                        .is_some()
                {
                    return owner.finish_transaction(
                        &target,
                        true,
                        application,
                        write,
                        Some(&current),
                    );
                }
                owner.capture_registered_creation_source(&mut application, &endpoint);
                if let Some(removing) = publish_catalog {
                    application.publish_creation_catalog(
                        target.workspace(),
                        &owner.credentials,
                        removing,
                    );
                }
            }
            owner.finish_source_transaction(&target, true, application, write)
        })
        .await
    }

    /// Reads the current source configuration.
    /// # Errors
    /// Returns the source authority's diagnostic when its observation cannot be captured.
    pub async fn source_settings(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
    ) -> Result<super::super::configuration::settings::SourceSettings, SourceSettingsError> {
        if let Some(directory) = target.workspace() {
            use super::super::configuration::settings::SettingsError;
            let registration = self
                .require_registered_workspace(directory)
                .map_err(|_| SourceSettingsError::Source(SettingsError::ExecutionUnavailable))?;
            return self
                .read_registered_workspace_settings(registration.id, None)
                .await;
        }
        let owner = self.clone();
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            target.validate().map_err(SourceSettingsError::Source)?;
            let application = owner.applications.lock();
            let result = owner.configuration.read_source_settings(&target);
            let mut projection = result;
            if let Ok(projection) = &mut projection {
                projection.application = application.view(&target.application_scope());
                projection.process_bindings = Some(owner.process_policy());
            }
            drop(application);
            projection.map_err(SourceSettingsError::Source)
        })
        .await
        .map_err(|_| {
            SourceSettingsError::Source(
                super::super::configuration::settings::SettingsError::Committed,
            )
        })?
    }

    /// The Workflow files physically owned by one source scope. A pure read:
    /// it takes no application lock and publishes nothing.
    /// # Errors
    /// Rejects a redirected target.
    pub async fn workflow_library(
        &self,
        target: super::super::configuration::settings::SourceTarget,
    ) -> Result<super::super::workflow_authoring::WorkflowLibrary, SourceSettingsError> {
        let endpoint = self
            .workspace_source_endpoint(&target)
            .await
            .map_err(SourceSettingsError::Source)?;
        let owner = self.clone();
        Self::blocking(move || match endpoint {
            Some(endpoint) => owner
                .configuration
                .bound_workflow_library(&target, &endpoint),
            None => owner.configuration.workflow_library(&target),
        })
        .await
    }

    /// The complete authorized source of one exact Workflow file.
    /// # Errors
    /// Rejects a redirected target and an unreadable file.
    pub async fn workflow_source(
        &self,
        target: super::super::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
    ) -> Result<super::super::workflow_authoring::WorkflowSource, SourceSettingsError> {
        let endpoint = self
            .workspace_source_endpoint(&target)
            .await
            .map_err(SourceSettingsError::Source)?;
        let owner = self.clone();
        Self::blocking(move || match endpoint {
            Some(endpoint) => owner
                .configuration
                .bound_workflow_source(&target, &endpoint, &id),
            None => owner.configuration.workflow_source(&target, &id),
        })
        .await
    }

    /// Read one bounded page of registered Workflow Model/Profile choices.
    /// # Errors
    /// Rejects redirected source ownership or a changed catalog revision.
    pub async fn workflow_model_choices(
        &self,
        target: super::super::configuration::settings::SourceTarget,
        query: super::super::workflow_authoring::WorkflowModelChoicesQuery,
        expected_revision: Option<String>,
    ) -> Result<super::super::workflow_authoring::WorkflowModelChoices, SourceSettingsError> {
        let endpoint = self
            .workspace_source_endpoint(&target)
            .await
            .map_err(SourceSettingsError::Source)?;
        let owner = self.clone();
        Self::blocking(move || {
            if let Some(endpoint) = endpoint {
                let captured = owner
                    .configuration
                    .capture_bound_authored_settings(&endpoint, None)?;
                return super::super::workflow_authoring::captured_model_choices(
                    captured,
                    target.scope(),
                    query,
                    expected_revision.as_deref(),
                );
            }
            owner
                .configuration
                .workflow_model_choices(&target, query, expected_revision.as_deref())
        })
        .await
    }

    /// Check one candidate Workflow document offline.
    /// # Errors
    /// Rejects a redirected target or context.
    pub async fn check_workflow(
        &self,
        target: super::super::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
        document: crate::workflow_file::WorkflowFileDocument,
        context: Option<std::path::PathBuf>,
        explain: bool,
    ) -> Result<super::super::workflow_authoring::WorkflowCheckReport, SourceSettingsError> {
        let dependency_target = if target.workspace().is_none() {
            context.clone().map(|directory| {
                super::super::configuration::settings::SourceTarget::Workspace { directory }
            })
        } else {
            None
        };
        let endpoint = self
            .workspace_source_endpoint(dependency_target.as_ref().unwrap_or(&target))
            .await
            .map_err(SourceSettingsError::Source)?;
        let owner = self.clone();
        Self::blocking(move || {
            owner.configuration.check_workflow_at(
                &target,
                &id,
                document,
                context.as_deref(),
                explain,
                endpoint.as_ref(),
            )
        })
        .await
    }

    /// Analyze the exact current candidate; no runtime/dependency preparation.
    /// # Errors
    /// Rejects invalid source authority or candidate/query capacity.
    pub async fn analyze_workflow(
        &self,
        target: super::super::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
        document: crate::workflow_file::WorkflowFileDocument,
        generation: String,
        query: Option<crate::runtime::workflow::authoring::WorkflowAnalysisQuery>,
    ) -> Result<super::super::workflow_authoring::WorkflowAnalysisReport, SourceSettingsError> {
        let owner = self.clone();
        Self::blocking(move || {
            use super::super::configuration::settings::SettingsError;
            if let Some(path) = target.workspace() {
                if owner
                    .registered_workspace(path)
                    .map_err(SettingsError::Io)?
                    .is_none_or(|row| row.removing)
                {
                    return Err(SettingsError::ExecutionUnavailable);
                }
                return super::super::workflow_authoring::analyze_candidate(
                    &target, &id, &document, generation, query,
                );
            }
            owner
                .configuration
                .analyze_workflow(&target, &id, &document, generation, query)
        })
        .await
    }

    async fn blocking<T: Send + 'static>(
        read: impl FnOnce() -> Result<T, super::super::configuration::settings::SettingsError>
        + Send
        + 'static,
    ) -> Result<T, SourceSettingsError> {
        tokio::task::spawn_blocking(read)
            .await
            .map_err(|error| {
                SourceSettingsError::Source(
                    super::super::configuration::settings::SettingsError::Io(
                        std::io::Error::other(error.to_string()),
                    ),
                )
            })?
            .map_err(SourceSettingsError::Source)
    }

    fn capture_committed_source(
        &self,
        application: &mut super::super::configuration::application::ApplicationState,
        target: &super::super::configuration::settings::SourceTarget,
        transfer: Option<(
            crate::runtime::resources::SourceScope,
            super::super::configuration::settings::TransferOperation,
        )>,
        publish_catalog: Option<bool>,
    ) -> Vec<BoundCapture> {
        use super::super::configuration::settings::{SourceTarget, TransferOperation};
        use crate::runtime::resources::SourceScope;
        let mut bound = Vec::new();
        if let Some((from, operation)) = transfer {
            if from == SourceScope::User || operation == TransferOperation::Move {
                bound.extend(self.capture_source_consumers(application, target));
            }
            if from == SourceScope::Workspace || operation == TransferOperation::Move {
                bound.extend(self.capture_source_consumers(application, &SourceTarget::User));
            }
        } else {
            bound.extend(self.capture_source_consumers(application, target));
        }
        if let Some(removing) = publish_catalog {
            application.publish_creation_catalog(target.workspace(), &self.credentials, removing);
        }
        bound
    }

    /// Commit one source edit and transfer its application responsibility.
    /// The revision is captured from candidate bytes at native publication,
    /// never from a subsequent current-state read.
    /// # Errors
    /// Stale/invalid sources and unconfirmed durable commitment remain explicit.
    #[allow(clippy::too_many_lines)]
    pub async fn write_source_settings(
        &self,
        target: &super::super::configuration::settings::SourceTarget,
        expected: String,
        mutation: super::super::configuration::settings::SourceMutation,
    ) -> Result<super::super::configuration::observation::SourceWriteReceipt, SourceSettingsError>
    {
        if let Some(directory) = target.workspace() {
            use super::super::configuration::settings::SettingsError;
            let registration = self
                .require_registered_workspace(directory)
                .map_err(|_| SourceSettingsError::Source(SettingsError::ExecutionUnavailable))?;
            return self
                .write_registered_workspace_settings(registration.id, expected, mutation)
                .await;
        }
        let owner = self.clone();
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            use super::super::configuration::settings::SourceMutation;
            target.validate().map_err(SourceSettingsError::Source)?;
            let prepared_skill = owner
                .configuration
                .prepare_skill_content(&target, &expected, &mutation)
                .map_err(SourceSettingsError::Source)?;
            let mut application = owner.applications.lock();
            let display_only = matches!(&mutation, SourceMutation::SkillDisplay { .. });
            let transfer = match &mutation {
                SourceMutation::ResourceTransfer {
                    from, operation, ..
                } => Some((*from, *operation)),
                _ => None,
            };
            let publish_catalog = creation_catalog_change(&mutation);
            let result = if let Some(prepared) = prepared_skill {
                owner.configuration.commit_skill_transfer(prepared)
            } else {
                owner
                    .configuration
                    .write_source_settings(&target, &expected, mutation)
            };
            let bound = if !display_only
                && (result.is_ok()
                    || matches!(
                        &result,
                        Err(super::super::configuration::settings::SettingsError::Committed)
                    )) {
                let bound = owner.capture_committed_source(
                    &mut application,
                    &target,
                    transfer,
                    publish_catalog,
                );
                owner.applications.notify(&application);
                bound
            } else {
                Vec::new()
            };
            let configuration_revision = application
                .view(&target.application_scope())
                .map(|application| application.version);
            drop(application);
            owner.applications.run(owner.clone());
            owner.capture_bound_consumers(bound);
            #[cfg(test)]
            owner
                .configuration
                .test_hooks
                .reach("after_coordination_transfer");
            result
                .map(
                    |revision| super::super::configuration::observation::SourceWriteReceipt {
                        revision,
                        configuration_revision,
                    },
                )
                .map_err(SourceSettingsError::Source)
        })
        .await
        .map_err(|_| {
            SourceSettingsError::Source(
                super::super::configuration::settings::SettingsError::Committed,
            )
        })?
    }
}

#[derive(Debug)]
pub enum SourceSettingsError {
    Source(super::super::configuration::settings::SettingsError),
}
