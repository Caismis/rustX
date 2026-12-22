use super::{
    Closing, ConversationId, Deserialize, Failure, FleetAction, FleetAuthority, FleetCommand,
    FleetOutcome, JsonSchema, OptionalExtension, ProductRoot, Serialize, SessionId,
    TransactionBehavior, apply, card, create, database, existing, member, members, open, params,
    receipt, record,
};

pub(super) const PREFIX: &str = "fleet-agent:";

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FleetCreation {
    pub name: String,
    pub max_active_members: u32,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetManagement {
    Invite {
        session_id: SessionId,
        conversation_id: ConversationId,
    },
    Leave,
    Retire {
        membership_id: String,
    },
    Stop,
    SetEdge {
        source: String,
        target: String,
        enabled: bool,
    },
    SetLimit {
        max_active_members: u32,
    },
    SetDuties {
        membership_id: String,
        duties: String,
    },
}

fn operation_id(caller: &str, operation: &str) -> Result<String, String> {
    if operation.trim().is_empty() {
        return Err("Missing Fleet operation ID".into());
    }
    Ok(format!(
        "{PREFIX}{}",
        serde_json::to_string(&(caller, operation)).expect("Fleet operation")
    ))
}

fn creation_key(
    session: &SessionId,
    conversation: &ConversationId,
    operation: &str,
    creation: &FleetCreation,
) -> Result<(String, String), String> {
    Ok((
        operation_id(session.as_str(), operation)?,
        serde_json::to_string(&(session, conversation, creation)).expect("Fleet creation"),
    ))
}

pub(crate) fn has_creation_receipt(
    root: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
) -> Result<bool, String> {
    let Some(db) = existing(root)? else {
        return Ok(false);
    };
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM memberships m JOIN commands c ON c.fleet=m.fleet
         WHERE m.session=?1 AND m.conversation=?2 AND m.departed=0
           AND c.id GLOB 'fleet-agent:*' AND json_extract(c.action,'$[0]')=?1
           AND json_extract(c.action,'$[1]')=?2 AND json_extract(c.outcome,'$.Ok.membership_id')=m.id)",
        params![session.as_str(),conversation.as_str()], |row| row.get(0)).map_err(database)
}

pub(crate) fn creation_receipt(
    root: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    operation: &str,
    creation: &FleetCreation,
) -> Result<FleetOutcome, String> {
    let (id, payload) = creation_key(session, conversation, operation, creation)?;
    receipt(&open(&root.root().join("fleet.sqlite3"))?, &id, &payload)?
        .ok_or_else(|| "Only an independent Root can create a Fleet".into())
}

pub(crate) fn create_and_join(
    root: &ProductRoot,
    session: &SessionId,
    conversation: &ConversationId,
    operation: &str,
    creation: &FleetCreation,
    validation: Result<(), String>,
) -> Result<FleetOutcome, String> {
    let (id, payload) = creation_key(session, conversation, operation, creation)?;
    let mut db = open(&root.root().join("fleet.sqlite3"))?;
    let mut tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    if let Some(prior) = receipt(&tx, &id, &payload)? {
        return Ok(prior);
    }
    if let Err(reason) = validation {
        return record(tx, &id, None, &payload, Err(reason));
    }
    let save = tx.savepoint().map_err(database)?;
    let result = create(&save, &creation.name, creation.max_active_members).and_then(|team| {
        apply(
            &save,
            &FleetAction::Join {
                fleet_id: team.fleet_id,
                session_id: session.clone(),
                conversation_id: conversation.clone(),
            },
            None,
        )
    });
    let outcome = match result {
        Ok(joined) => {
            save.commit().map_err(database)?;
            Ok(joined)
        }
        Err(Failure::Rejected(reason)) => {
            save.finish().map_err(database)?;
            Err(reason.into())
        }
        Err(Failure::Database(error)) => return Err(database(error)),
    };
    let owner = outcome.as_ref().ok().map(|o| o.fleet_id.clone());
    record(tx, &id, owner.as_deref(), &payload, outcome)
}

pub(crate) enum ManagementResult {
    Committed(FleetOutcome),
    Closing(Closing),
}

fn proposal(
    grant: &FleetAuthority,
    operation: &str,
    revision: &str,
    management: &FleetManagement,
) -> Result<(String, String), String> {
    let id = operation_id(&grant.membership, operation)?;
    let payload = serde_json::to_string(&(grant, revision, management)).expect("Fleet management");
    Ok((id, payload))
}

pub(crate) enum ManagementReview {
    Committed(FleetOutcome),
    Pending(super::Fleet),
}

pub(crate) fn management_review(
    root: &ProductRoot,
    grant: &FleetAuthority,
    operation: &str,
    revision: &str,
    management: &FleetManagement,
) -> Result<ManagementReview, String> {
    let (id, payload) = proposal(grant, operation, revision, management)?;
    let mut db = existing(root)?.ok_or("Fleet authority expired")?;
    let tx = db.transaction().map_err(database)?;
    member::check_grant(&tx, grant)?;
    if let Some(prior) = receipt(&tx, &id, &payload)? {
        return Ok(ManagementReview::Committed(prior));
    }
    super::fleets(&tx, Some(&grant.fleet))?
        .pop()
        .filter(|team| !team.closing && team.revision == revision)
        .map(ManagementReview::Pending)
        .ok_or_else(|| "Fleet changed. Read fleet_info before proposing another change.".into())
}

pub(crate) fn manage(
    root: &ProductRoot,
    grant: &FleetAuthority,
    operation: &str,
    expected_revision: &str,
    management: FleetManagement,
    validation: Result<(), String>,
) -> Result<ManagementResult, String> {
    use FleetManagement::{Invite, Leave, Retire, SetDuties, SetEdge, SetLimit, Stop};
    let (id, payload) = proposal(grant, operation, expected_revision, &management)?;
    let mut db = existing(root)?.ok_or("Fleet authority expired")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    if let Some(prior) = receipt(&tx, &id, &payload)? {
        return Ok(ManagementResult::Committed(prior));
    }
    let fleet_id = grant.fleet.clone();
    let (revision, closing): (String, Option<String>) = tx
        .query_row(
            "SELECT CAST(revision AS TEXT),closing FROM fleets WHERE id=?",
            [&fleet_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(database)?
        .ok_or("Fleet authority expired")?;
    if let Some(json) = closing {
        let intent: Closing =
            serde_json::from_str(&json).map_err(|_| "Invalid Fleet close intent")?;
        if intent.command.command_id == id && intent.agent_payload.as_ref() == Some(&payload) {
            return Ok(ManagementResult::Closing(intent));
        }
        return Err("Fleet closure pending".into());
    }
    member::check_grant(&tx, grant)?;
    if revision != expected_revision {
        return Err("Fleet changed. Refresh before confirming.".into());
    }
    let commit = |tx, result| {
        record(tx, &id, Some(&grant.fleet), &payload, result).map(ManagementResult::Committed)
    };
    if let Err(reason) = validation {
        return commit(tx, Err(reason));
    }
    let action = match management {
        Invite {
            session_id,
            conversation_id,
        } => FleetAction::Join {
            fleet_id,
            session_id,
            conversation_id,
        },
        SetEdge {
            source,
            target,
            enabled,
        } => FleetAction::SetEdge {
            fleet_id,
            expected_revision: revision,
            source,
            target,
            enabled,
        },
        SetLimit { max_active_members } => FleetAction::SetLimit {
            expected_revision: revision,
            fleet_id,
            max_active_members,
        },
        SetDuties {
            membership_id,
            duties,
        } => {
            return set_duties(tx, grant, &id, &payload, membership_id, &duties);
        }
        Stop => FleetAction::Stop {
            fleet_id,
            expected_revision: revision,
            interrupt: false,
        },
        Leave => FleetAction::Remove {
            fleet_id,
            expected_revision: revision,
            membership_id: grant.membership.clone(),
        },
        Retire { ref membership_id } if membership_id == &grant.membership => {
            return commit(tx, Err("Retire requires a current peer".into()));
        }
        Retire { membership_id } => FleetAction::Remove {
            fleet_id,
            expected_revision: revision,
            membership_id,
        },
    };
    if matches!(
        action,
        FleetAction::Stop { .. } | FleetAction::Remove { .. }
    ) {
        return close(tx, grant, id, payload, action);
    }
    let result = match apply(&tx, &action, None) {
        Ok(outcome) => Ok(outcome),
        Err(Failure::Rejected(reason)) => Err(reason.into()),
        Err(Failure::Database(error)) => return Err(database(error)),
    };
    commit(tx, result)
}

fn set_duties(
    tx: rusqlite::Transaction<'_>,
    grant: &FleetAuthority,
    id: &str,
    payload: &str,
    membership_id: String,
    duties: &str,
) -> Result<ManagementResult, String> {
    let result = if membership_id == grant.membership {
        Err("Cannot assign your own duties".into())
    } else {
        match card::update_claims(&tx, &grant.fleet, &membership_id, None, Some(duties), None) {
            Ok(()) => Ok(FleetOutcome {
                fleet_id: grant.fleet.clone(),
                membership_id: Some(membership_id),
                run_id: None,
                message_id: None,
                interruptions: vec![],
            }),
            Err(Failure::Rejected(reason)) => Err(reason.into()),
            Err(Failure::Database(error)) => return Err(database(error)),
        }
    };
    record(tx, id, Some(&grant.fleet), payload, result).map(ManagementResult::Committed)
}

fn close(
    tx: rusqlite::Transaction<'_>,
    grant: &FleetAuthority,
    id: String,
    payload: String,
    action: FleetAction,
) -> Result<ManagementResult, String> {
    let mut members = members(&tx, &grant.fleet)?;
    if let FleetAction::Remove { membership_id, .. } = &action {
        members.retain(|m| &m.membership_id == membership_id);
        if members.is_empty() {
            return record(
                tx,
                &id,
                Some(&grant.fleet),
                &payload,
                Err("Membership is not active in this Fleet".into()),
            )
            .map(ManagementResult::Committed);
        }
    }
    let intent = Closing {
        command: FleetCommand {
            command_id: id,
            action,
        },
        members,
        interruptions: vec![],
        agent_payload: Some(payload),
    };
    tx.execute(
        "UPDATE fleets SET closing=? WHERE id=?",
        params![
            serde_json::to_string(&intent).expect("Fleet close intent"),
            grant.fleet
        ],
    )
    .map_err(database)?;
    tx.commit().map_err(database)?;
    Ok(ManagementResult::Closing(intent))
}
