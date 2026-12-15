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
        let observed = bytes.map(|bytes| settings::revision(bytes.as_deref()));
        let mut application = self.applications.lock();
        application.membership_document(target) == Some(&expected)
            && application.observe_membership_document(target, observed.as_deref())
    }

    pub(super) fn observe_membership_documents(
        &self,
        application: &mut ApplicationState,
        workspace: &std::path::Path,
        documents: &std::collections::BTreeMap<std::path::PathBuf, String>,
    ) {
        for (target, path) in [
            (
                SourceTarget::User,
                self.configuration.sources.config_path.clone(),
            ),
            (
                SourceTarget::Workspace {
                    directory: workspace.into(),
                },
                workspace.join("rustx.toml"),
            ),
        ] {
            if let Some(observed) = documents.get(&path) {
                application.observe_membership_document(&target, Some(observed));
            }
        }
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

    pub(super) async fn observe_membership(
        &self,
        session: &SessionId,
        incarnation: super::super::RuntimeIncarnationId,
        runtime: &ConversationRuntime,
        gate: &MembershipGate,
    ) {
        let mut changes = self.applications.subscribe();
        let mut failure = None;
        loop {
            if let Some((revision, attempt)) = failure {
                // A failed attempt is final. Only a new edit, explicit submission
                // or successful reconciliation may unblock its queued work.
                if gate.desired() != revision {
                    failure = None;
                    runtime.resume_membership_admission();
                    continue;
                }
                if self.configuration_application(session).is_some_and(|view| {
                    view.desired.attempt > attempt
                        && view.units.get(&ApplyUnit::Capabilities)
                            == Some(&UnitApplication::Applied)
                }) {
                    gate.applied.store(revision, Ordering::Release);
                    failure = None;
                    runtime.resume_membership_admission();
                    continue;
                }
                tokio::select! {
                    () = gate.retry.notified() => {},
                    result = changes.changed() => {
                        if result.is_err() { return; }
                        continue;
                    }
                }
            } else {
                gate.requested.notified().await;
            }
            failure = self
                .apply_membership(session, incarnation, runtime, gate, failure.is_some())
                .await;
        }
    }

    async fn apply_membership(
        &self,
        session: &SessionId,
        incarnation: super::super::RuntimeIncarnationId,
        runtime: &ConversationRuntime,
        gate: &MembershipGate,
        retry: bool,
    ) -> Option<(u64, u64)> {
        let desired = gate.desired();
        if gate.applied.load(Ordering::Acquire) >= desired {
            return None;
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
                    mode: if retry {
                        BoundObservationMode::Explicit
                    } else {
                        BoundObservationMode::Membership
                    },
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
            return None;
        }
        let mut changes = self.applications.subscribe();
        while gate.desired() == desired {
            let view = self.configuration_application(session)?;
            match view.units.get(&ApplyUnit::Capabilities)? {
                UnitApplication::Applied => {
                    gate.applied.store(desired, Ordering::Release);
                    break;
                }
                UnitApplication::Preparing | UnitApplication::Ready => {}
                UnitApplication::Failed { .. }
                | UnitApplication::Uncertain { .. }
                | UnitApplication::ProcessRestart => {
                    gate.failed.store(desired, Ordering::Release);
                    return Some((desired, view.desired.attempt));
                }
            }
            changes.changed().await.ok()?;
        }
        runtime.resume_membership_admission();
        None
    }
}
