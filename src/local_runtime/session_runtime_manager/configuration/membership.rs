use super::{
    BoundCapture, BoundObservationMode, ConversationRuntime, SessionId, SessionRuntimeManager,
};
use crate::local_runtime::configuration::{
    application::{ApplicationState, ApplyUnit, UnitApplication},
    observation::SourceWriteReceipt,
    settings::{ConfigMutation, SourceMutation, SourceTarget},
};
use crate::runtime::configuration_commit::MembershipGate;
use std::sync::{Arc, atomic::Ordering};

pub(super) fn is_membership(mutation: &SourceMutation) -> bool {
    matches!(
        mutation,
        SourceMutation::Config {
            mutation: ConfigMutation::WorkflowEnabled { .. }
        }
    )
}

impl SessionRuntimeManager {
    pub(in crate::local_runtime::session_runtime_manager) fn is_membership_echo(
        &self,
        target: &SourceTarget,
        endpoint: Option<&super::super::LocalExecutionEndpoint>,
    ) -> bool {
        use crate::local_runtime::settings;
        let Some(expected) = self
            .applications
            .lock()
            .membership_document(target)
            .map(str::to_owned)
        else {
            return false;
        };
        let bytes = match endpoint {
            Some(endpoint) => endpoint
                .workspace_document(std::path::Path::new("rustx.toml"))
                .map(|snapshot| snapshot.document.map(|(bytes, _)| bytes))
                .ok(),
            None => settings::read_source(&self.configuration.sources.config_path).ok(),
        };
        bytes.is_some_and(|bytes| settings::revision(bytes.as_deref()) == expected)
    }

    pub(super) fn publish_membership(
        &self,
        application: &mut ApplicationState,
        target: &SourceTarget,
        revision: String,
        document: String,
    ) -> SourceWriteReceipt {
        let version = application.publish_membership(target, revision.clone(), document);
        self.applications.notify(application);
        SourceWriteReceipt {
            revision,
            configuration_revision: Some(version),
        }
    }

    pub(super) fn membership_gate(
        &self,
        session: &SessionId,
        runtime: &ConversationRuntime,
    ) -> Arc<MembershipGate> {
        let Some(endpoint) = self
            .execution
            .configuration_endpoint(session)
            .ok()
            .flatten()
        else {
            return Arc::default();
        };
        let gate = Arc::new(MembershipGate {
            clocks: self
                .applications
                .lock()
                .membership_clocks(endpoint.workspace()),
            ..Default::default()
        });
        runtime.install_membership_gate(gate.clone());
        gate
    }

    pub(super) async fn apply_membership(
        &self,
        session: &SessionId,
        incarnation: super::super::RuntimeIncarnationId,
        runtime: &ConversationRuntime,
        gate: &MembershipGate,
    ) {
        let desired = gate.desired();
        if gate.applied.load(Ordering::Acquire) >= desired {
            return;
        }
        let owner = self.clone();
        let id = session.clone();
        let captured = tokio::task::spawn_blocking(move || {
            let mut application = owner.applications.lock();
            if !owner.is_current_resident(&id, incarnation) {
                return false;
            }
            let Some(input) = owner.bound_watch_input(&id) else {
                return false;
            };
            let Ok(Some(endpoint)) = owner.configuration_endpoint(&id) else {
                return false;
            };
            let ticket = application.begin_bound_capture(id.clone());
            drop(application);
            owner
                .capture_bound_consumers(vec![BoundCapture {
                    session: id,
                    input,
                    endpoint,
                    watch: None,
                    mode: BoundObservationMode::Membership,
                    ticket,
                    prefetched_python: None,
                }])
                .retained
        })
        .await;
        if !matches!(captured, Ok(true)) {
            if self.is_current_resident(session, incarnation) {
                runtime.resume_membership_admission();
            }
            return;
        }
        let mut changes = self.applications.subscribe();
        while gate.desired() == desired {
            let view = self.applications.lock().view(session.as_str());
            if view
                .as_ref()
                .and_then(|view| view.units.get(&ApplyUnit::Capabilities))
                == Some(&UnitApplication::Applied)
            {
                gate.applied.store(desired, Ordering::Release);
                break;
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
        runtime.resume_membership_admission();
    }
}
