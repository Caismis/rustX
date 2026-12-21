use super::{
    BoardTarget, Connection, ConversationId, Failure, FleetOutcome, OptionalExtension, ProductRoot,
    TransactionBehavior, board, database, existing, params, receipt, record,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const POST_PREFIX: &str = "fleet-member:";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FleetAuthority {
    pub fleet: String,
    pub run: String,
    pub membership: String,
}

pub(crate) fn authority(
    root: &ProductRoot,
    session: &super::SessionId,
    conversation: &ConversationId,
) -> Result<Option<FleetAuthority>, String> {
    let Some(db) = existing(root)? else {
        return Ok(None);
    };
    db.query_row(
        "SELECT f.id,f.run,m.id FROM memberships m JOIN fleets f ON f.id=m.fleet
         WHERE m.session=? AND m.conversation=? AND m.departed=0 AND f.run IS NOT NULL AND f.closing IS NULL",
        params![session.as_str(), conversation.as_str()],
        |row| {
            Ok(FleetAuthority {
                fleet: row.get(0)?,
                run: row.get(1)?,
                membership: row.get(2)?,
            })
        },
    )
    .optional()
    .map_err(database)
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemberPost {
    target: BoardTarget,
    body: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BoardRead {
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Request {
    #[serde(rename = "fleet_info")]
    Info {},
    #[serde(rename = "fleet_peers")]
    Peers {},
    #[serde(rename = "fleet_board_read")]
    BoardRead(BoardRead),
    #[serde(rename = "fleet_post")]
    Post(MemberPost),
}

pub(crate) fn collaborate(
    root: &ProductRoot,
    grant: &FleetAuthority,
    operation: &str,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    if !args.is_object() {
        return Err("Expected Fleet tool arguments".into());
    }
    let request: Request = serde_json::from_value(Value::Object(serde_json::Map::from_iter([(
        tool.to_owned(),
        args,
    )])))
    .map_err(|e| e.to_string())?;
    let mut db = existing(root)?.ok_or("Fleet authority expired")?;
    let behavior = if matches!(request, Request::Post { .. }) {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    };
    let tx = db.transaction_with_behavior(behavior).map_err(database)?;
    let name: String = tx
        .query_row(
            "SELECT f.name FROM fleets f JOIN memberships m ON m.fleet=f.id
         WHERE f.id=? AND f.run=? AND f.closing IS NULL AND m.id=? AND m.departed=0",
            params![grant.fleet, grant.run, grant.membership],
            |row| row.get(0),
        )
        .optional()
        .map_err(database)?
        .ok_or("Fleet authority expired")?;
    match request {
        Request::Info {} => Ok(json!({
            "fleet_id":grant.fleet,"fleet_name":name,"run_id":grant.run,
            "membership_id":grant.membership,
        })),
        Request::Peers {} => peers(&tx, grant),
        Request::BoardRead(BoardRead { before }) => Ok(json!(board::read_page(
            &tx,
            &grant.fleet,
            before.as_deref()
        )?)),
        Request::Post(MemberPost { mut target, body }) => {
            if operation.trim().is_empty() {
                return Err("Missing Fleet post operation ID".into());
            }
            if let BoardTarget::Members { membership_ids } = &mut target {
                membership_ids.sort_unstable();
            }
            let id = format!("{POST_PREFIX}{}:{operation}", grant.membership);
            let action = serde_json::to_string(&(grant, &target, &body)).expect("Member post");
            if let Some(prior) = receipt(&tx, &id, &action)? {
                return Ok(json!({"message_id":prior.message_id}));
            }
            let outcome = match board::publish(
                &tx,
                &grant.fleet,
                &grant.run,
                Some(&grant.membership),
                &target,
                &body,
            ) {
                Ok(message_id) => Ok(FleetOutcome {
                    fleet_id: grant.fleet.clone(),
                    membership_id: Some(grant.membership.clone()),
                    run_id: Some(grant.run.clone()),
                    message_id: Some(message_id),
                    interruptions: vec![],
                }),
                Err(Failure::Rejected(reason)) => Err(reason.to_owned()),
                Err(Failure::Database(error)) => return Err(database(error)),
            };
            let result = record(tx, &id, Some(&grant.fleet), &action, outcome)?;
            Ok(json!({"message_id":result.message_id}))
        }
    }
}

fn peers(db: &Connection, grant: &FleetAuthority) -> Result<Value, String> {
    let mut stmt = db
        .prepare(
            "SELECT m.id,m.session,m.conversation,
          EXISTS(SELECT 1 FROM edges WHERE fleet=?1 AND source=?2 AND target=m.id),
          EXISTS(SELECT 1 FROM edges WHERE fleet=?1 AND source=m.id AND target=?2)
         FROM memberships m WHERE m.fleet=?1 AND m.departed=0 AND m.id<>?2 ORDER BY m.rowid",
        )
        .map_err(database)?;
    let peers = stmt
        .query_map(params![grant.fleet, grant.membership], |row| {
            Ok(json!({
                "membership_id":row.get::<_,String>(0)?,
                "session_id":row.get::<_,String>(1)?,
                "conversation_id":row.get::<_,String>(2)?,
                "can_send":row.get::<_,bool>(3)?,
                "can_receive":row.get::<_,bool>(4)?,
            }))
        })
        .map_err(database)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(database)?;
    Ok(json!({"peers":peers}))
}
