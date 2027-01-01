use crate::runtime::{
    identity::{ConversationId, SessionId},
    local_storage::ProductRoot,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

mod board;
pub(crate) mod roster;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SpawnOrigin {
    #[schemars(with = "String")]
    pub id: uuid::Uuid,
    pub operation_id: String,
    pub fleet_id: String,
    pub fleet_name: String,
    pub creator_id: String,
    pub creator_name: String,
    pub creator_session: SessionId,
    pub created_at_ms: u64,
    #[schemars(with = "Option<String>")]
    pub template_id: Option<uuid::Uuid>,
}
mod card;
mod management;
mod member;
pub(crate) mod spawn;
mod task;
pub use board::{
    BoardFile, BoardPage, BoardPost, BoardSender, BoardTarget, InterruptStatus, Interruption,
};
pub(crate) use board::{Closing, begin_close, closing, eligible, head, page, pending, settle};
pub(crate) use card::request as card_request;
pub use card::{FleetCardRequest, FleetCardResult};
pub use management::{FleetCreation, FleetManagement};
pub(crate) use management::{
    ManagementResult, ManagementReview, create_and_join, creation_receipt, has_creation_receipt,
    manage, management_review,
};
pub(crate) use member::{BoardRead, FleetAuthority, MemberPost, authority, collaborate};
pub use task::{FleetTaskRequest, FleetTaskResult};
pub(crate) use task::{TaskError, request as task_request};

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
    pub run_id: Option<String>,
    pub message_id: Option<String>,
    pub interruptions: Vec<Interruption>,
}

#[derive(JsonSchema, Deserialize, Serialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fleet {
    pub revision: String,
    pub run_id: Option<String>,
    pub closing: bool,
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
    Start {
        fleet_id: String,
        expected_revision: String,
    },
    Stop {
        fleet_id: String,
        expected_revision: String,
        interrupt: bool,
    },
    Post {
        fleet_id: String,
        run_id: String,
        target: BoardTarget,
        body: String,
        #[serde(default)]
        files: Vec<BoardFile>,
    },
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
        expected_revision: String,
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

pub(super) fn open(path: &Path) -> Result<Connection, String> {
    let db =
        Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(database)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")
        .map_err(database)?;
    match db
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
        .map_err(database)?
    {
        0 => db
            .execute_batch(include_str!("fleet/schema.sql"))
            .map_err(database)?,
        6 => (),
        version => {
            return Err(format!(
                "Unsupported Fleet database version {version}, expected 6"
            ));
        }
    }
    Ok(db)
}

pub(super) fn existing(root: &ProductRoot) -> Result<Option<Connection>, String> {
    let path = root.root().join("fleet.sqlite3");
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Fleet database unavailable".into()),
        Ok(_) => {}
    }
    open(&path).map(Some)
}

pub(crate) fn current_fleets(
    root: &ProductRoot,
) -> Result<std::collections::HashMap<String, String>, String> {
    let Some(db) = existing(root)? else {
        return Ok(std::collections::HashMap::new());
    };
    db.prepare("SELECT session, fleet FROM memberships WHERE departed=0")
        .map_err(database)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(database)?
        .collect::<Result<_, _>>()
        .map_err(database)
}

pub(crate) fn binding(
    root: &ProductRoot,
    id: &SessionId,
) -> Result<Option<ConversationId>, String> {
    let Some(db) = existing(root)? else {
        return Ok(None);
    };
    bound_conversation(&db, id)
}

pub(super) fn bound_conversation(
    db: &Connection,
    id: &SessionId,
) -> Result<Option<ConversationId>, String> {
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
    let Some(mut db) = existing(root)? else {
        return Ok(Vec::new());
    };
    let tx = db.transaction().map_err(database)?;
    fleets(&tx, None)
}

fn fleets(tx: &Connection, selected: Option<&str>) -> Result<Vec<Fleet>, String> {
    let mut fleets = tx
        .prepare("SELECT id,name,member_limit,CAST(revision AS TEXT),run,closing IS NOT NULL FROM fleets WHERE ?1 IS NULL OR id=?1 ORDER BY rowid")
        .map_err(database)?
        .query_map([selected], |row| {
            Ok(Fleet {
                fleet_id: row.get(0)?,
                name: row.get(1)?,
                max_active_members: row.get(2)?,
                revision: row.get(3)?,
                run_id: row.get(4)?,
                closing: row.get(5)?,
                members: vec![],
                edges: vec![],
            })
        })
        .map_err(database)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(database)?;
    let mut edges = tx
        .prepare("SELECT source,target FROM edges WHERE fleet=? ORDER BY source,target")
        .map_err(database)?;
    for fleet in &mut fleets {
        fleet.members = members(tx, &fleet.fleet_id)?;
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

fn members(db: &Connection, fleet: &str) -> Result<Vec<FleetMember>, String> {
    let mut stmt = db.prepare_cached("SELECT id,session,conversation FROM memberships WHERE fleet=? AND departed=0 ORDER BY rowid").map_err(database)?;
    let mut rows = stmt.query([fleet]).map_err(database)?;
    let mut members = Vec::new();
    while let Some(row) = rows.next().map_err(database)? {
        members.push(FleetMember {
            membership_id: row.get(0).map_err(database)?,
            session_id: SessionId::parse(row.get::<_, String>(1).map_err(database)?)
                .map_err(|_| "Invalid stored binding")?,
            conversation_id: ConversationId::parse(row.get::<_, String>(2).map_err(database)?)
                .map_err(|_| "Invalid stored binding")?,
        });
    }
    Ok(members)
}

fn receipt(db: &Connection, id: &str, action: &str) -> Result<Option<FleetOutcome>, String> {
    let prior = db
        .query_row(
            "SELECT coalesce(action,''),coalesce(outcome,'') FROM commands WHERE id=?",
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

#[derive(Clone, Copy)]
pub(crate) struct FleetContext<'a> {
    pub root: &'a ProductRoot,
    pub catalog: Option<&'a super::session::SessionCatalog>,
}

impl<'a> FleetContext<'a> {
    pub(crate) fn without_catalog(root: &'a ProductRoot) -> Self {
        Self {
            root,
            catalog: None,
        }
    }
}

pub(crate) fn execute(
    context: FleetContext<'_>,
    command: &FleetCommand,
    validate: impl FnOnce() -> Result<(), String>,
) -> Result<FleetOutcome, String> {
    execute_prepared(context, command, validate, None)
}

fn validate_command_id(id: &str) -> Result<(), String> {
    if id.trim().is_empty()
        || id.len() > 256
        || id.starts_with(member::POST_PREFIX)
        || id.starts_with(management::PREFIX)
    {
        return Err("Invalid Fleet command ID".into());
    }
    Ok(())
}

pub(crate) fn command_receipt(
    root: &ProductRoot,
    command: &FleetCommand,
) -> Result<Option<FleetOutcome>, String> {
    validate_command_id(&command.command_id)?;
    let Some(db) = existing(root)? else {
        return Ok(None);
    };
    receipt(
        &db,
        &command.command_id,
        &serde_json::to_string(&command.action).map_err(|e| e.to_string())?,
    )
}

pub(crate) fn execute_prepared(
    context: FleetContext<'_>,
    command: &FleetCommand,
    validate: impl FnOnce() -> Result<(), String>,
    interruptions: Option<Vec<Interruption>>,
) -> Result<FleetOutcome, String> {
    validate_command_id(&command.command_id)?;
    let action = serde_json::to_string(&command.action).map_err(|e| e.to_string())?;
    execute_action(context, command, validate, interruptions, &action)
}

pub(crate) fn finish_intent(root: &ProductRoot, intent: Closing) -> Result<FleetOutcome, String> {
    let context = FleetContext::without_catalog(root);
    if let Some(payload) = intent.agent_payload {
        execute_action(
            context,
            &intent.command,
            || Ok(()),
            Some(intent.interruptions),
            &payload,
        )
    } else {
        execute_prepared(
            context,
            &intent.command,
            || Ok(()),
            Some(intent.interruptions),
        )
    }
}

fn execute_action(
    context: FleetContext<'_>,
    command: &FleetCommand,
    validate: impl FnOnce() -> Result<(), String>,
    interruptions: Option<Vec<Interruption>>,
    action: &str,
) -> Result<FleetOutcome, String> {
    let id = &command.command_id;
    let mut db = open(&context.root.root().join("fleet.sqlite3"))?;
    if let Some(result) = receipt(&db, id, action)? {
        return Ok(result);
    }
    let validation = validate();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    if let Some(result) = receipt(&tx, id, action)? {
        return Ok(result);
    }
    board::check_closing(&tx, command, interruptions.is_some())?;
    let outcome = match validation {
        Err(reason) => Err(reason),
        Ok(()) => match apply(&tx, &command.action, context.catalog) {
            Ok(mut result) => {
                if let Some(reports) = interruptions {
                    result.interruptions = reports;
                    tx.execute(
                        "UPDATE fleets SET closing=NULL WHERE id=?",
                        [&result.fleet_id],
                    )
                    .map_err(database)?;
                }
                Ok(result)
            }
            Err(Failure::Rejected(reason)) => Err(reason.to_owned()),
            Err(Failure::Database(error)) => return Err(database(error)),
        },
    };
    record(tx, id, command.action.fleet_id(), action, outcome)
}

fn record(
    tx: rusqlite::Transaction<'_>,
    id: &str,
    fleet: Option<&str>,
    action: &str,
    outcome: Result<FleetOutcome, String>,
) -> Result<FleetOutcome, String> {
    let encoded = serde_json::to_string(&outcome).map_err(|_| "Cannot encode Fleet receipt")?;
    tx.execute(
        "INSERT INTO commands(id,fleet,action,outcome) VALUES(?,?,?,?)",
        params![id, fleet, action, encoded],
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
        run_id: None,
        message_id: None,
        interruptions: vec![],
    })
}

fn occupancy(db: &Connection, fleet_id: &str) -> Result<(u32, u32, String), Failure> {
    db.query_row(
        "SELECT member_limit,
                (SELECT count(*) FROM memberships WHERE fleet=?1 AND departed=0) +
                (SELECT count(*) FROM spawns WHERE fleet=?1 AND lease IS NOT NULL),
                CAST(revision AS TEXT)
         FROM fleets WHERE id=?1",
        [fleet_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
    )
    .optional()?
    .ok_or(Failure::Rejected("Fleet does not exist"))
}

fn check_revision(action: &FleetAction, revision: &str) -> Result<(), Failure> {
    if let FleetAction::Start {
        expected_revision, ..
    }
    | FleetAction::Stop {
        expected_revision, ..
    }
    | FleetAction::Remove {
        expected_revision, ..
    }
    | FleetAction::SetEdge {
        expected_revision, ..
    }
    | FleetAction::SetLimit {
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
    Ok(())
}

fn apply(
    db: &Connection,
    action: &FleetAction,
    catalog: Option<&super::session::SessionCatalog>,
) -> Result<FleetOutcome, Failure> {
    use FleetAction::{Create, Disband, Join, Post, Remove, SetEdge, SetLimit, Start, Stop};
    let Some(fleet_id) = action.fleet_id() else {
        let Create {
            name,
            max_active_members,
        } = action
        else {
            unreachable!()
        };
        return create(db, name, *max_active_members);
    };
    let (limit, count, revision) = occupancy(db, fleet_id)?;
    check_revision(action, &revision)?;
    let mut outcome = FleetOutcome {
        fleet_id: fleet_id.to_owned(),
        membership_id: None,
        run_id: None,
        message_id: None,
        interruptions: vec![],
    };
    match action {
        Create { .. } => unreachable!(),
        Start { .. } => {
            let run = uuid::Uuid::now_v7().to_string();
            if db.execute(
                "UPDATE fleets SET run=? WHERE id=? AND run IS NULL",
                [run.as_str(), fleet_id],
            )? == 0
            {
                return Err(Failure::Rejected("Fleet is already running"));
            }
            outcome.run_id = Some(run);
        }
        Stop { .. } => {
            if db.execute(
                "UPDATE fleets SET run=NULL WHERE id=? AND run IS NOT NULL",
                [fleet_id],
            )? == 0
            {
                return Err(Failure::Rejected("Fleet is stopped"));
            }
            db.execute("UPDATE spawns SET lease=NULL WHERE fleet=?", [fleet_id])?;
            db.execute(
                "UPDATE board SET settled=1 WHERE fleet=? AND settled=0",
                [fleet_id],
            )?;
        }
        Post {
            run_id,
            target,
            body,
            files,
            ..
        } => {
            outcome.message_id = Some(board::publish(
                board::Publication { db, catalog },
                fleet_id,
                run_id,
                None,
                target,
                body,
                files.clone(),
            )?);
            return Ok(outcome);
        }
        Join { .. } | Remove { .. } | SetEdge { .. } | SetLimit { .. } => {
            edit_members(db, action, &mut outcome, limit, count)?;
        }
        Disband { .. } => {
            db.execute(
                "UPDATE commands SET fleet=NULL,action=NULL,outcome=NULL WHERE fleet=?",
                [fleet_id],
            )?;
            db.execute("DELETE FROM fleets WHERE id=?", [fleet_id])?;
        }
    }
    db.execute(
        "UPDATE fleets SET revision=revision+1 WHERE id=?",
        [fleet_id],
    )?;
    Ok(outcome)
}

fn edit_members(
    db: &Connection,
    action: &FleetAction,
    outcome: &mut FleetOutcome,
    limit: u32,
    count: u32,
) -> Result<(), Failure> {
    use FleetAction::{Join, Remove, SetEdge, SetLimit};
    let fleet_id = &outcome.fleet_id;
    match action {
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
                "UPDATE spawns SET lease=NULL WHERE creator=?",
                [membership_id],
            )?;
            task::release_departing(db, fleet_id, membership_id)?;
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
        _ => unreachable!(),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
