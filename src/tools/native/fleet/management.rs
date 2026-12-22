use super::{FleetAuthority, FleetTools, fleet};
use fleet::{Fleet, FleetCreation, FleetEdge, FleetManagement};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    operation_id: String,
    name: String,
    max_active_members: u32,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manage {
    operation_id: String,
    expected_revision: String,
    action: FleetManagement,
}

impl FleetTools {
    pub(super) async fn create(&self, arguments: Value) -> Result<Value, String> {
        let Create {
            operation_id,
            name,
            max_active_members,
        } = serde_json::from_value(arguments).map_err(|e| e.to_string())?;
        let creation = FleetCreation {
            name,
            max_active_members,
        };
        let outcome = if self.replay_creation || self.grant.is_some() || !self.current() {
            fleet::creation_receipt(
                &self.binding.root,
                &self.binding.session,
                &self.conversation,
                &operation_id,
                &creation,
            )?
        } else {
            self.binding
                .manager
                .create(
                    &self.binding.session,
                    &self.conversation,
                    &operation_id,
                    creation,
                )
                .await?
        };
        let mut result = json!(outcome);
        result["activation"] =
            json!("Created stopped. Ask the user to select this team in Fleet and choose Start.");
        Ok(result)
    }

    pub(super) async fn manage(
        &self,
        grant: &FleetAuthority,
        arguments: Value,
    ) -> Result<Value, String> {
        let Manage {
            operation_id,
            expected_revision,
            action,
        } = serde_json::from_value(arguments).map_err(|e| e.to_string())?;
        let outcome = self
            .binding
            .manager
            .manage(grant, &operation_id, &expected_revision, action)
            .await?;
        Ok(json!(outcome))
    }

    pub(crate) fn review(&self, arguments: &mut Value) -> Result<Option<Value>, String> {
        let request: Manage =
            serde_json::from_value(arguments.clone()).map_err(|e| e.to_string())?;
        let grant = self.grant.as_ref().ok_or("Missing Fleet membership")?;
        let team = match fleet::management_review(
            &self.binding.root,
            grant,
            &request.operation_id,
            &request.expected_revision,
            &request.action,
        )? {
            fleet::ManagementReview::Committed(prior) => return Ok(Some(json!(prior))),
            fleet::ManagementReview::Pending(team) => team,
        };
        arguments["review"] = preview(team, grant, &request.action)?;
        Ok(None)
    }
}

fn preview(
    mut team: Fleet,
    grant: &FleetAuthority,
    action: &FleetManagement,
) -> Result<Value, String> {
    use FleetManagement::{Invite, Leave, Retire, SetDuties, SetEdge, SetLimit, Stop};
    let before = groups(&team);
    let mut affected = Vec::new();
    let mut added = 0;
    let active = |id: &str| team.members.iter().any(|m| m.membership_id == id);
    match action {
        Invite { .. } => added = 1,
        Leave | Retire { .. } => {
            let target = match action {
                Retire { membership_id }
                    if membership_id != &grant.membership && active(membership_id) =>
                {
                    membership_id
                }
                Leave => &grant.membership,
                _ => return Err("Retire requires a current peer".into()),
            };
            team.members.retain(|m| &m.membership_id != target);
            affected.extend(
                team.edges
                    .extract_if(.., |e| &e.source == target || &e.target == target),
            );
        }
        SetEdge {
            source,
            target,
            enabled,
        } => {
            if source == target || !active(source) || !active(target) {
                return Err("An edge requires two distinct active members".into());
            }
            let edge = FleetEdge {
                source: source.clone(),
                target: target.clone(),
            };
            if team.edges.contains(&edge) == *enabled {
                return Err("The edge already has the requested state".into());
            }
            if *enabled {
                team.edges.push(edge.clone());
            } else {
                team.edges.retain(|e| e != &edge);
            }
            affected.push(edge);
        }
        SetDuties { membership_id, .. }
            if membership_id == &grant.membership || !active(membership_id) =>
        {
            return Err("Select a current peer to change duties".into());
        }
        Stop | SetLimit { .. } | SetDuties { .. } => {}
    }
    Ok(
        json!({"fleet_id": grant.fleet, "name": team.name, "run_id": grant.run, "membership_id": grant.membership,
        "affected_edges": affected, "groups_before": before, "groups_after": groups(&team) + added}),
    )
}

fn groups(team: &Fleet) -> usize {
    let mut neighbors: HashMap<&str, Vec<&str>> = team
        .members
        .iter()
        .map(|m| (m.membership_id.as_str(), Vec::new()))
        .collect();
    for edge in &team.edges {
        neighbors
            .entry(&edge.source)
            .or_default()
            .push(&edge.target);
        neighbors
            .entry(&edge.target)
            .or_default()
            .push(&edge.source);
    }
    let mut count = 0;
    for member in &team.members {
        if !neighbors.contains_key(member.membership_id.as_str()) {
            continue;
        }
        count += 1;
        let mut stack = vec![member.membership_id.as_str()];
        while let Some(id) = stack.pop() {
            if let Some(peers) = neighbors.remove(id) {
                stack.extend(peers);
            }
        }
    }
    count
}
