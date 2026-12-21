use crate::runtime::{
    identity::{ConversationId, SessionId},
    local_storage::ProductRoot,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FleetCommand {
    pub command_id: String,
    pub action: FleetAction,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FleetOutcome {
    pub fleet_id: String,
    pub membership_id: Option<String>,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fleet {
    pub revision: String,
    pub fleet_id: String,
    pub name: String,
    pub max_active_members: u32,
    pub members: Vec<FleetMember>,
    pub edges: Vec<FleetEdge>,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FleetMember {
    pub membership_id: String,
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FleetEdge {
    pub source: String,
    pub target: String,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetAction {
    Create {
        name: String,
        max_active_members: u32,
    },
    Join {
        fleet_id: String,
        session_id: SessionId,
        conversation_id: ConversationId,
    },
    Remove {
        fleet_id: String,
        expected_revision: String,
        membership_id: String,
    },
    SetEdge {
        fleet_id: String,
        expected_revision: String,
        source: String,
        target: String,
        enabled: bool,
    },
    SetLimit {
        fleet_id: String,
        max_active_members: u32,
    },
    Disband {
        fleet_id: String,
        expected_revision: String,
    },
}

fn database(_: rusqlite::Error) -> String {
    "Fleet database unavailable".into()
}

fn open(path: &Path) -> Result<Connection, String> {
    let db =
        Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(database)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")
        .map_err(database)?;
    if db
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
        .map_err(database)?
        == 0
    {
        db.execute_batch(include_str!("fleet/schema.sql"))
            .map_err(database)?;
    }
    Ok(db)
}

pub(crate) fn binding(
    root: &ProductRoot,
    id: &SessionId,
) -> Result<Option<ConversationId>, String> {
    let path = root.root().join("fleet.sqlite3");
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Fleet database unavailable".into()),
        Ok(_) => {}
    }
    let db = open(&path)?;
    db.query_row(
        "SELECT conversation FROM memberships WHERE session=? AND departed=0",
        [id.as_str()],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(database)?
    .map(ConversationId::parse)
    .transpose()
    .map_err(|_| "Invalid stored Conversation ID".into())
}

pub(crate) fn list(root: &ProductRoot) -> Result<Vec<Fleet>, String> {
    let mut db = open(&root.root().join("fleet.sqlite3"))?;
    let tx = db.transaction().map_err(database)?;
    let mut fleets = tx
        .prepare("SELECT id,name,member_limit,CAST(revision AS TEXT) FROM fleets ORDER BY rowid")
        .map_err(database)?
        .query_map([], |row| {
            Ok(Fleet {
                fleet_id: row.get(0)?,
                name: row.get(1)?,
                max_active_members: row.get(2)?,
                revision: row.get(3)?,
                members: vec![],
                edges: vec![],
            })
        })
        .map_err(database)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(database)?;
    let mut members = tx
        .prepare(
            "SELECT id,session,conversation FROM memberships
         WHERE fleet=? AND departed=0 ORDER BY rowid",
        )
        .map_err(database)?;
    let mut edges = tx
        .prepare("SELECT source,target FROM edges WHERE fleet=? ORDER BY source,target")
        .map_err(database)?;
    for fleet in &mut fleets {
        let mut rows = members.query([&fleet.fleet_id]).map_err(database)?;
        while let Some(row) = rows.next().map_err(database)? {
            fleet.members.push(FleetMember {
                membership_id: row.get(0).map_err(database)?,
                session_id: SessionId::parse(row.get::<_, String>(1).map_err(database)?)
                    .map_err(|_| "Invalid stored binding")?,
                conversation_id: ConversationId::parse(row.get::<_, String>(2).map_err(database)?)
                    .map_err(|_| "Invalid stored binding")?,
            });
        }
        fleet.edges = edges
            .query_map([&fleet.fleet_id], |row| {
                Ok(FleetEdge {
                    source: row.get(0)?,
                    target: row.get(1)?,
                })
            })
            .map_err(database)?
            .collect::<Result<_, _>>()
            .map_err(database)?;
    }
    Ok(fleets)
}

fn receipt(db: &Connection, id: &str, action: &str) -> Result<Option<FleetOutcome>, String> {
    let prior = db
        .query_row(
            "SELECT action,outcome FROM commands WHERE id=?",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(database)?;
    match prior {
        Some((payload, _)) if payload != action => {
            Err("Fleet command ID already used for a different action".into())
        }
        Some((_, outcome)) => serde_json::from_str::<Result<FleetOutcome, String>>(&outcome)
            .map_err(|_| "Invalid Fleet command receipt")?
            .map(Some),
        None => Ok(None),
    }
}

pub(crate) fn execute(
    root: &ProductRoot,
    command: &FleetCommand,
    validate: impl FnOnce() -> Result<(), String>,
) -> Result<FleetOutcome, String> {
    let id = &command.command_id;
    if id.trim().is_empty() || id.len() > 256 {
        return Err("Expected a Fleet command ID of 1–256 bytes".into());
    }
    let mut db = open(&root.root().join("fleet.sqlite3"))?;
    let action = serde_json::to_string(&command.action).map_err(|e| e.to_string())?;
    if let Some(result) = receipt(&db, id, &action)? {
        return Ok(result);
    }
    let validation = validate();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    if let Some(result) = receipt(&tx, id, &action)? {
        return Ok(result);
    }
    let outcome = match validation {
        Err(reason) => Err(reason),
        Ok(()) => match apply(&tx, &command.action) {
            Ok(result) => Ok(result),
            Err(Failure::Rejected(reason)) => Err(reason.to_owned()),
            Err(Failure::Database(error)) => return Err(database(error)),
        },
    };
    let encoded = serde_json::to_string(&outcome).map_err(|_| "Cannot encode Fleet receipt")?;
    tx.execute(
        "INSERT INTO commands(id,action,outcome) VALUES(?,?,?)",
        params![id, action, encoded],
    )
    .map_err(database)?;
    tx.commit().map_err(database)?;
    outcome
}

#[derive(Debug)]
enum Failure {
    Rejected(&'static str),
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for Failure {
    fn from(value: rusqlite::Error) -> Self {
        Self::Database(value)
    }
}

fn create(db: &Connection, name: &str, max_active_members: u32) -> Result<FleetOutcome, Failure> {
    if name.trim().is_empty() || name.len() > 256 {
        return Err(Failure::Rejected("Expected a Fleet name of 1–256 bytes"));
    }
    if max_active_members == 0 {
        return Err(Failure::Rejected("Fleet limit must be positive"));
    }
    let id = uuid::Uuid::now_v7().to_string();
    db.execute(
        "INSERT INTO fleets(id,name,member_limit) VALUES(?,?,?)",
        params![id, name, max_active_members],
    )?;
    Ok(FleetOutcome {
        fleet_id: id,
        membership_id: None,
    })
}

fn occupancy(db: &Connection, fleet_id: &str, action: &FleetAction) -> Result<(u32, u32), Failure> {
    let (limit, count, revision) = db
        .query_row(
            "SELECT member_limit,
                (SELECT count(*) FROM memberships WHERE fleet=?1 AND departed=0),
                CAST(revision AS TEXT)
         FROM fleets WHERE id=?1",
            [fleet_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
        )
        .optional()?
        .ok_or(Failure::Rejected("Fleet does not exist"))?;
    if let FleetAction::Remove {
        expected_revision, ..
    }
    | FleetAction::SetEdge {
        expected_revision, ..
    }
    | FleetAction::Disband {
        expected_revision, ..
    } = action
        && *expected_revision != revision
    {
        return Err(Failure::Rejected(
            "Fleet changed. Refresh before confirming.",
        ));
    }
    Ok((limit, count))
}

fn apply(db: &Connection, action: &FleetAction) -> Result<FleetOutcome, Failure> {
    use FleetAction::{Create, Disband, Join, Remove, SetEdge, SetLimit};
    let fleet_id = match action {
        Create {
            name,
            max_active_members,
        } => {
            return create(db, name, *max_active_members);
        }
        Join { fleet_id, .. }
        | Remove { fleet_id, .. }
        | SetEdge { fleet_id, .. }
        | SetLimit { fleet_id, .. }
        | Disband { fleet_id, .. } => fleet_id,
    };
    let (limit, count) = occupancy(db, fleet_id, action)?;
    let mut outcome = FleetOutcome {
        fleet_id: fleet_id.clone(),
        membership_id: None,
    };
    match action {
        Create { .. } => unreachable!(),
        Join {
            session_id,
            conversation_id,
            ..
        } => {
            if count >= limit {
                return Err(Failure::Rejected("Fleet member limit reached"));
            }
            let id = uuid::Uuid::now_v7().to_string();
            let inserted = db.execute(
                "INSERT INTO memberships(id,fleet,session,conversation) VALUES(?,?,?,?)
                 ON CONFLICT(session) WHERE departed=0 DO NOTHING",
                params![id, fleet_id, session_id.as_str(), conversation_id.as_str()],
            )?;
            if inserted == 0 {
                return Err(Failure::Rejected("Session already belongs to a Fleet"));
            }
            outcome.membership_id = Some(id);
        }
        Remove { membership_id, .. } => {
            if db.execute(
                "UPDATE memberships SET departed=1 WHERE fleet=? AND id=? AND departed=0",
                [fleet_id, membership_id],
            )? == 0
            {
                return Err(Failure::Rejected("Membership is not active in this Fleet"));
            }
            db.execute(
                "DELETE FROM edges WHERE fleet=?1 AND (source=?2 OR target=?2)",
                [fleet_id, membership_id],
            )?;
        }
        SetEdge {
            source,
            target,
            enabled,
            ..
        } => {
            let endpoints = db.query_row(
                "SELECT count(*) FROM memberships WHERE fleet=? AND departed=0 AND id IN (?,?)",
                [fleet_id, source, target],
                |row| row.get::<_, u32>(0),
            )?;
            if endpoints != 2 {
                return Err(Failure::Rejected(
                    "Edge requires two distinct active members of this Fleet",
                ));
            }
            db.execute(
                if *enabled {
                    "INSERT INTO edges(fleet,source,target) VALUES(?,?,?) ON CONFLICT DO NOTHING"
                } else {
                    "DELETE FROM edges WHERE fleet=? AND source=? AND target=?"
                },
                [fleet_id, source, target],
            )?;
        }
        SetLimit {
            max_active_members, ..
        } => {
            if *max_active_members == 0 || *max_active_members < count {
                return Err(Failure::Rejected(
                    "Fleet limit must be positive and cover current membership",
                ));
            }
            db.execute(
                "UPDATE fleets SET member_limit=? WHERE id=?",
                params![max_active_members, fleet_id],
            )?;
        }
        Disband { .. } => {
            db.execute("DELETE FROM fleets WHERE id=?", [fleet_id])?;
        }
    }
    db.execute(
        "UPDATE fleets SET revision=revision+1 WHERE id=?",
        [fleet_id],
    )?;
    Ok(outcome)
}

#[cfg(test)]
mod tests;
