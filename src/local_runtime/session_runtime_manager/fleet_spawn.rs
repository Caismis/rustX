use super::{FleetManager, SessionRuntimeManager, bindings::validate_join};
use crate::local_runtime::{
    environment::workspaces::WorkspaceRegistration,
    fleet::{FleetAuthority, FleetMember, SpawnOrigin, spawn},
    session::{SessionPersistentState, SpawnEnvironment, SpawnSettings},
};
use crate::runtime::{ApprovalMode, local_storage::ProductRoot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum WorkspaceSource {
    #[default]
    Inherit,
    Existing {
        workspace_id: String,
    },
    Template {
        workspace_id: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpawnRequest {
    operation_id: String,
    expected_revision: String,
    name: String,
    brief: String,
    #[serde(default)]
    workspace: WorkspaceSource,
    model: Option<String>,
    profile: Option<String>,
    reasoning: Option<String>,
    approval_mode: Option<ApprovalMode>,
    #[serde(default)]
    incoming: Vec<String>,
    #[serde(default)]
    outgoing: Vec<String>,
}

impl SpawnRequest {
    fn payload(&self) -> String {
        let mut payload = json!(self);
        payload
            .as_object_mut()
            .expect("Spawn request")
            .remove("expected_revision");
        payload.to_string()
    }

    fn settings(&self) -> SpawnSettings {
        SpawnSettings {
            name: self.name.clone(),
            model: self.model.clone(),
            profile: self.profile.clone(),
            reasoning: self.reasoning.clone(),
            approval_mode: self.approval_mode,
        }
    }
}

pub(crate) enum SpawnReview {
    Committed(Value),
    Pending { review: Value, required: bool },
}

struct Proposal {
    creator: FleetMember,
    creator_name: String,
    fleet_name: String,
    source: WorkspaceRegistration,
    template_revision: Option<String>,
    review: Value,
    required: bool,
}

pub(super) struct Creation {
    pub(super) name: String,
    pub(super) origin: SpawnOrigin,
    workspace: Uuid,
    fingerprint: String,
}

impl Creation {
    pub(super) fn validate(
        &self,
        capture: &crate::local_runtime::configuration::AdmittedSessionConfig,
        workspace: Option<Uuid>,
    ) -> Result<(), String> {
        let model = capture.input.model.as_ref().ok_or("Missing Spawn model")?;
        if workspace != Some(self.workspace)
            || SpawnEnvironment::capture(capture, model)?.fingerprint != self.fingerprint
        {
            return Err("Spawn configuration changed during creation".into());
        }
        Ok(())
    }
}

struct Slot<'a> {
    root: &'a ProductRoot,
    reservation: spawn::Reservation,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Err(error) = spawn::release(self.root, &self.reservation) {
            eprintln!("Fleet reservation release failed: {error}");
        }
    }
}

fn elevated(creator: ApprovalMode, destination: ApprovalMode) -> bool {
    use ApprovalMode::{Automatic, FullAccess, Plan};
    matches!(
        (creator, destination),
        (Plan, Automatic | FullAccess) | (Automatic, FullAccess)
    )
}

#[test]
fn spawn_requires_approval_for_every_increase_in_mode() {
    use ApprovalMode::{Automatic, FullAccess, Plan};
    for (creator, decisions) in [
        (Plan, [false, true, true]),
        (Automatic, [false, false, true]),
        (FullAccess, [false; 3]),
    ] {
        assert_eq!(
            [Plan, Automatic, FullAccess].map(|mode| elevated(creator, mode)),
            decisions
        );
    }
}

#[cfg(test)]
fn interrupt_spawn(phase: &str) {
    if std::env::var("RUSTX_TEST_SPAWN_EXIT").as_deref() == Ok(phase) {
        std::process::exit(78);
    }
}

impl FleetManager {
    fn driver(&self) -> Result<Arc<SessionRuntimeManager>, String> {
        self.fleet_delivery
            .driver
            .get()
            .and_then(|upgrade| upgrade())
            .ok_or_else(|| "Fleet driver unavailable".into())
    }

    pub(crate) async fn review_spawn(
        &self,
        grant: &FleetAuthority,
        request: &SpawnRequest,
        creator_mode: ApprovalMode,
    ) -> Result<SpawnReview, String> {
        let manager = self.driver()?;
        let root = self.catalog.lock().await.product.clone();
        match manager
            .proposal(&root, grant, request, creator_mode)
            .await?
        {
            Ok(proposal) => Ok(SpawnReview::Pending {
                review: proposal.review,
                required: proposal.required,
            }),
            Err(receipt) => Ok(SpawnReview::Committed(json!(receipt))),
        }
    }

    pub(crate) async fn spawn(
        &self,
        grant: &FleetAuthority,
        request: SpawnRequest,
        creator_mode: ApprovalMode,
        review: Value,
    ) -> Result<Value, String> {
        let manager = self.driver()?;
        let root = self.catalog.lock().await.product.clone();
        let gate = self.fleet_delivery.gate(&format!(
            "spawn:{}:{}",
            grant.membership, request.operation_id
        ));
        let _guard = gate.lock().await;
        let proposal = match manager
            .proposal(&root, grant, &request, creator_mode)
            .await?
        {
            Ok(proposal) => proposal,
            Err(receipt) => return Ok(json!(receipt)),
        };
        if proposal.review != review {
            return Err("Spawn configuration changed. Review the new destination.".into());
        }
        let mut environment = review;
        let fields = environment.as_object_mut().expect("Spawn review object");
        for label in ["creator_name", "fleet", "workspace_name"] {
            fields.remove(label);
        }
        let slot = Slot {
            root: &root,
            reservation: spawn::reserve(
                &root,
                grant,
                &request.operation_id,
                &request.expected_revision,
                &request.payload(),
                &environment.to_string(),
                (&proposal.creator_name, &proposal.fleet_name),
            )?,
        };
        let (current, session, conversation) = self
            .ensure_recruit(&manager, grant, &request, proposal, &slot.reservation)
            .await?;
        let catalog = self.catalog.lock().await;
        let latest = manager
            .workspace_by_id(current.id)
            .map_err(|e| e.to_string())?;
        if latest.identity != current.identity
            || latest.path != current.path
            || (matches!(request.workspace, WorkspaceSource::Existing { .. })
                && !latest.template_eligible)
        {
            return Err("Spawn Workspace changed before binding".into());
        }
        if catalog.workspace_id(&session) != Some(current.id)
            || catalog
                .settings_revision(&session)
                .map_err(|e| e.to_string())?
                != 0
        {
            return Err("Spawn target changed before binding".into());
        }
        catalog
            .confirm_catalog_durability()
            .map_err(|e| e.to_string())?;
        validate_join(&catalog, &manager.registry, &session, &conversation)?;
        let result = spawn::bind(
            crate::local_runtime::fleet::FleetContext {
                root: &root,
                catalog: Some(&catalog),
            },
            grant,
            &slot.reservation,
            &session,
            &conversation,
            &request.brief,
            &request.incoming,
            &request.outgoing,
        )?;
        #[cfg(test)]
        interrupt_spawn("binding");
        self.fleet_delivery.changed.notify_one();
        Ok(json!(result))
    }

    async fn ensure_recruit(
        &self,
        manager: &SessionRuntimeManager,
        grant: &FleetAuthority,
        request: &SpawnRequest,
        proposal: Proposal,
        reservation: &spawn::Reservation,
    ) -> Result<
        (
            WorkspaceRegistration,
            super::SessionId,
            super::ConversationId,
        ),
        String,
    > {
        let id = reservation.id;
        let (seconds, nanos) = id
            .get_timestamp()
            .ok_or("Missing Spawn timestamp")?
            .to_unix();
        let origin = SpawnOrigin {
            id,
            operation_id: request.operation_id.clone(),
            fleet_id: grant.fleet.clone(),
            fleet_name: reservation.fleet_name.clone(),
            creator_id: grant.membership.clone(),
            creator_name: reservation.creator_name.clone(),
            creator_session: proposal.creator.session_id.clone(),
            created_at_ms: seconds * 1000 + u64::from(nanos / 1_000_000),
            template_id: proposal
                .template_revision
                .as_ref()
                .map(|_| proposal.source.id),
        };
        let destination = if let Some(revision) = proposal.template_revision {
            manager
                .create_managed_workspace(
                    format!("fleet:{}", grant.membership),
                    id,
                    Some(proposal.source.id),
                    request.name.clone(),
                    Some(revision),
                    Some(origin.clone()),
                )
                .await
                .map_err(|e| e.to_string())?
        } else {
            proposal.source
        };
        #[cfg(test)]
        interrupt_spawn("workspace");
        let current = manager
            .workspace_by_id(destination.id)
            .map_err(|e| e.to_string())?;
        if current.identity != destination.identity
            || current.path != destination.path
            || (matches!(request.workspace, WorkspaceSource::Existing { .. })
                && !current.template_eligible)
        {
            return Err("Spawn Workspace changed".into());
        }
        let (resolved, state, name) = manager
            .resolve_recruit(&current, request.settings())
            .await?;
        if proposal.review["configuration"] != resolved.fingerprint {
            return Err("Spawn destination configuration changed".into());
        }
        let previous = self.catalog.lock().await.lookup_spawn(id);
        let (session, conversation) = if let Some(ids) = previous {
            ids
        } else {
            let creation = Creation {
                name,
                origin,
                workspace: current.id,
                fingerprint: resolved.fingerprint.clone(),
            };
            let result = manager
                .create_session_inner(state, vec![], None, None, Some(creation))
                .await
                .map_err(|e| e.to_string())?;
            (result.session.id, result.session.active_conversation_id)
        };
        #[cfg(test)]
        interrupt_spawn("session");
        if manager
            .resolve_recruit(&current, request.settings())
            .await?
            .0
            .fingerprint
            != resolved.fingerprint
        {
            return Err("Spawn destination changed before binding".into());
        }
        Ok((current, session, conversation))
    }
}

impl SessionRuntimeManager {
    async fn resolve_recruit(
        &self,
        row: &WorkspaceRegistration,
        settings: SpawnSettings,
    ) -> Result<(SpawnEnvironment, SessionPersistentState, String), String> {
        let endpoint = self
            .workspace_observation(row.id)
            .await
            .and_then(|scope| scope.endpoint())
            .map_err(|e| e.to_string())?;
        let configuration = self.configuration.clone();
        let credentials = self.credentials.clone();
        let path = row.path.clone();
        tokio::task::spawn_blocking(move || {
            settings.resolve(&path, |input| {
                configuration
                    .capture_session_application(input, &credentials, Some(&endpoint))?
                    .context
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn proposal(
        &self,
        root: &ProductRoot,
        grant: &FleetAuthority,
        request: &SpawnRequest,
        creator_mode: ApprovalMode,
    ) -> Result<Result<Proposal, spawn::SpawnResult>, String> {
        let team = match spawn::review(
            root,
            grant,
            &request.operation_id,
            &request.expected_revision,
            &request.payload(),
        )? {
            Ok(team) => team,
            Err(receipt) => return Ok(Err(receipt)),
        };
        if request.brief.trim().is_empty() || request.brief.len() > 65536 {
            return Err("Invalid Spawn brief".into());
        }
        for peers in [&request.incoming, &request.outgoing] {
            let mut seen = std::collections::HashSet::new();
            for peer in peers {
                if peer == &grant.membership
                    || !seen.insert(peer)
                    || !team.members.iter().any(|m| m.membership_id == *peer)
                {
                    return Err("Invalid additional Spawn edge".into());
                }
            }
        }
        let creator = team
            .members
            .iter()
            .find(|m| m.membership_id == grant.membership)
            .ok_or("Missing creator")?
            .clone();
        let catalog = self.sessions.catalog.lock().await;
        let summary = catalog
            .summary(&creator.session_id)
            .map_err(|e| e.to_string())?;
        let creator_name = summary
            .name
            .unwrap_or_else(|| creator.session_id.to_string());
        let source = match &request.workspace {
            WorkspaceSource::Inherit => {
                let (state, id) = catalog
                    .schedule_settings(&creator.session_id)
                    .map_err(|e| e.to_string())?;
                let row = self
                    .require_registered_workspace(&state.cwd)
                    .map_err(|e| e.to_string())?;
                if id.is_some_and(|bound| row.id != bound) {
                    return Err("Creator Workspace changed".into());
                }
                row
            }
            WorkspaceSource::Existing { workspace_id }
            | WorkspaceSource::Template { workspace_id } => {
                let row = self
                    .workspace_by_id(
                        Uuid::parse_str(workspace_id).map_err(|_| "Invalid Workspace ID")?,
                    )
                    .map_err(|e| e.to_string())?;
                if !row.template_eligible {
                    return Err("Workspace is not eligible for Spawn".into());
                }
                row
            }
        };
        if catalog.spawn_origin(&creator.session_id).is_some() {
            return Err("Recursive recruitment is unavailable".into());
        }
        drop(catalog);
        let (environment, _, _) = self.resolve_recruit(&source, request.settings()).await?;
        let template_revision = if matches!(request.workspace, WorkspaceSource::Template { .. }) {
            Some(
                self.inspect_workspace_template(source.id)
                    .await
                    .map_err(|e| e.to_string())?
                    .1,
            )
        } else {
            None
        };
        let required = elevated(creator_mode, environment.mode)
            || !request.incoming.is_empty()
            || !request.outgoing.is_empty();
        let review = json!({"fleet":team.name, "creator":creator, "creator_name":creator_name, "creator_mode":creator_mode,
            "target_mode":environment.mode, "configuration":environment.fingerprint, "workspace_id":source.id,
            "workspace_name":source.display_name, "workspace_identity":source.identity, "template_revision":template_revision,
            "bidirectional_with":grant.membership, "incoming":request.incoming, "outgoing":request.outgoing});
        Ok(Ok(Proposal {
            creator,
            creator_name,
            fleet_name: team.name,
            source,
            template_revision,
            review,
            required,
        }))
    }
}
