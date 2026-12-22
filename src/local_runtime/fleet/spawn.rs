use super::{
    BoardTarget, Connection, ConversationId, Deserialize, Failure, Fleet, FleetAction,
    FleetAuthority, OptionalExtension, ProductRoot, Serialize, SessionId, TransactionBehavior,
    apply, board, database, existing, fleets, member, occupancy, params,
};
use uuid::Uuid;

#[derive(Debug)]
pub(crate) struct Reservation {
    pub id: Uuid,
    pub creator_name: String,
    pub fleet_name: String,
    lease: String,
    revision: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub(crate) struct SpawnResult {
    pub operation: Uuid,
    pub fleet_id: String,
    pub run_id: String,
    pub membership_id: String,
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
    pub message_id: String,
}

fn failure(error: Failure) -> String {
    match error {
        Failure::Rejected(reason) => reason.into(),
        Failure::Database(error) => database(error),
    }
}

fn check(db: &Connection, grant: &FleetAuthority, revision: &str) -> Result<Fleet, String> {
    fleets(db, Some(&grant.fleet))?
        .pop()
        .filter(|fleet| !fleet.closing && fleet.revision == revision)
        .ok_or_else(|| "Fleet changed. Refresh before confirming.".into())
}

struct Intent {
    id: String,
    environment: String,
    creator_name: String,
    fleet_name: String,
    active: bool,
    outcome: Option<String>,
}

fn lookup(
    db: &Connection,
    grant: &FleetAuthority,
    operation: &str,
    payload: &str,
) -> Result<Option<Intent>, String> {
    member::check_grant(db, grant)?;
    if operation.trim().is_empty() {
        return Err("Missing Spawn operation ID".into());
    }
    let prior = db.query_row(
        "SELECT id,environment,lease IS NOT NULL,outcome,run=? AND payload=?,creator_name,fleet_name FROM spawns WHERE creator=? AND operation=?",
        params![grant.run,payload,grant.membership,operation],
        |row| Ok((Intent { creator_name:row.get(5)?,fleet_name:row.get(6)?,id: row.get(0)?, environment: row.get(1)?, active: row.get(2)?, outcome: row.get(3)? },row.get::<_,bool>(4)?)),
    ).optional().map_err(database)?;
    match prior {
        Some((_, false)) => Err("Spawn operation ID already used for a different request".into()),
        _ => Ok(prior.map(|(intent, _)| intent)),
    }
}

pub(crate) fn review(
    root: &ProductRoot,
    grant: &FleetAuthority,
    operation: &str,
    revision: &str,
    payload: &str,
) -> Result<Result<Fleet, SpawnResult>, String> {
    let mut db = existing(root)?.ok_or("Fleet authority expired")?;
    let tx = db.transaction().map_err(database)?;
    if let Some(intent) = lookup(&tx, grant, operation, payload)? {
        if let Some(outcome) = intent.outcome {
            return serde_json::from_str(&outcome)
                .map(Err)
                .map_err(|_| "Invalid Spawn receipt".into());
        }
        if intent.active {
            return Err("Spawn already in progress".into());
        }
    }
    check(&tx, grant, revision).map(Ok)
}

pub(crate) fn reserve(
    root: &ProductRoot,
    grant: &FleetAuthority,
    operation: &str,
    revision: &str,
    payload: &str,
    environment: &str,
    (creator_name, fleet_name): (&str, &str),
) -> Result<Reservation, String> {
    let mut db = existing(root)?.ok_or("Fleet authority expired")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    let prior = lookup(&tx, grant, operation, payload)?;
    check(&tx, grant, revision)?;
    let (limit, count, _) = occupancy(&tx, &grant.fleet).map_err(failure)?;
    if count >= limit {
        return Err("Fleet member limit reached".into());
    }
    let lease = Uuid::now_v7().to_string();
    let (id, creator_name, fleet_name) = if let Some(intent) = prior {
        if intent.active || intent.outcome.is_some() {
            return Err("Spawn already reserved or committed".into());
        }
        if intent.environment != environment {
            return Err("Spawn environment changed".into());
        }
        let id = Uuid::parse_str(&intent.id).map_err(|_| "Invalid Spawn ID")?;
        tx.execute(
            "UPDATE spawns SET lease=? WHERE id=?",
            params![lease, intent.id],
        )
        .map_err(database)?;
        (id, intent.creator_name, intent.fleet_name)
    } else {
        let id = Uuid::now_v7();
        tx.execute("INSERT INTO spawns(id,fleet,creator,operation,run,payload,environment,lease,creator_name,fleet_name) VALUES(?,?,?,?,?,?,?,?,?,?)",params![id.to_string(),grant.fleet,grant.membership,operation,grant.run,payload,environment,lease,creator_name,fleet_name]).map_err(database)?;
        (id, creator_name.to_owned(), fleet_name.to_owned())
    };
    tx.commit().map_err(database)?;
    Ok(Reservation {
        id,
        creator_name,
        fleet_name,
        lease,
        revision: revision.into(),
    })
}

pub(crate) fn release(root: &ProductRoot, reservation: &Reservation) -> Result<(), String> {
    if let Some(db) = existing(root)? {
        db.execute(
            "UPDATE spawns SET lease=NULL WHERE id=? AND lease=?",
            params![reservation.id.to_string(), reservation.lease],
        )
        .map_err(database)?;
    }
    Ok(())
}

pub(crate) fn recover(root: &ProductRoot) -> Result<(), String> {
    if let Some(db) = existing(root)? {
        db.execute("UPDATE spawns SET lease=NULL WHERE lease IS NOT NULL", [])
            .map_err(database)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn bind(
    context: super::FleetContext<'_>,
    grant: &FleetAuthority,
    reservation: &Reservation,
    session: &SessionId,
    conversation: &ConversationId,
    brief: &str,
    incoming: &[String],
    outgoing: &[String],
) -> Result<SpawnResult, String> {
    let mut db = existing(context.root)?.ok_or("Fleet authority expired")?;
    let mut tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    let id = reservation.id.to_string();
    if tx.execute("UPDATE spawns SET lease=NULL WHERE id=? AND lease=? AND fleet=? AND run=? AND creator=?",params![id,reservation.lease,grant.fleet,grant.run,grant.membership]).map_err(database)? == 0 {
        return Err("Spawn reservation expired".into());
    }
    let savepoint = tx.savepoint().map_err(database)?;
    let result = (|| {
        member::check_grant(&savepoint, grant)?;
        let team = check(&savepoint, grant, &reservation.revision)?;
        let joined = apply(
            &savepoint,
            &FleetAction::Join {
                fleet_id: grant.fleet.clone(),
                session_id: session.clone(),
                conversation_id: conversation.clone(),
            },
            None,
        )
        .map_err(failure)?;
        let recruit = joined.membership_id.expect("Join creates a membership");
        let sources = std::iter::once(&grant.membership)
            .chain(incoming)
            .map(|peer| (peer, &recruit));
        let targets = std::iter::once(&grant.membership)
            .chain(outgoing)
            .map(|peer| (&recruit, peer));
        for (source, target) in sources.chain(targets) {
            let peer = if source == &recruit { target } else { source };
            if !team.members.iter().any(|m| &m.membership_id == peer) {
                return Err("Invalid Spawn edge endpoint".to_owned());
            }
            savepoint
                .execute(
                    "INSERT INTO edges(fleet,source,target) VALUES(?,?,?) ON CONFLICT DO NOTHING",
                    params![grant.fleet, source, target],
                )
                .map_err(database)?;
        }
        let message_id = board::publish(
            board::Publication {
                db: &savepoint,
                catalog: context.catalog,
            },
            &grant.fleet,
            &grant.run,
            Some(&grant.membership),
            &BoardTarget::Members {
                membership_ids: vec![recruit.clone()],
            },
            brief,
            vec![],
        )
        .map_err(failure)?;
        let result = SpawnResult {
            operation: reservation.id,
            fleet_id: grant.fleet.clone(),
            run_id: grant.run.clone(),
            membership_id: recruit,
            session_id: session.clone(),
            conversation_id: conversation.clone(),
            message_id,
        };
        let outcome = serde_json::to_string(&result).map_err(|_| "Cannot encode Spawn receipt")?;
        savepoint
            .execute(
                "UPDATE spawns SET outcome=? WHERE id=?",
                params![outcome, id],
            )
            .map_err(database)?;
        Ok(result)
    })();
    if result.is_ok() {
        savepoint.commit().map_err(database)?;
    } else {
        savepoint.finish().map_err(database)?;
    }
    tx.commit().map_err(database)?;
    result
}
