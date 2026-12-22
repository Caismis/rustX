use super::{
    BoardFile, BoardTarget, Connection, ConversationId, Failure, FleetOutcome, OptionalExtension,
    ProductRoot, TransactionBehavior, board, card, database, existing, params, receipt, record,
    task,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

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
         WHERE m.session=? AND m.conversation=? AND m.departed=0 AND f.run IS NOT NULL
         AND (f.closing IS NULL OR json_extract(f.closing,'$.command.action.membership_id')<>m.id)",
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
    #[serde(default)]
    files: Vec<BoardFile>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BoardRead {
    before: Option<String>,
}

pub(crate) fn collaborate(
    context: super::FleetContext<'_>,
    workspace: &Path,
    observer: &crate::local_runtime::session_runtime_manager::status::FleetObserver,
    grant: &FleetAuthority,
    operation: &str,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    let root = context.root;
    if !args.is_object() {
        return Err("Expected Fleet tool arguments".into());
    }
    match tool {
        "fleet_info" if args == json!({}) => card::info(root, observer, grant),
        "fleet_peers" => Ok(json!(card::request(
            root,
            observer,
            &grant.fleet,
            Some(grant),
            serde_json::from_value(args).map_err(|e| e.to_string())?
        )?)),
        "fleet_task" => Ok(json!(task::request(
            root,
            &grant.fleet,
            Some(grant),
            serde_json::from_value(args).map_err(|e| e.to_string())?
        )?)),
        "fleet_board_read" => {
            let BoardRead { before } = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let mut db = existing(root)?.ok_or("Fleet authority expired")?;
            let tx = db.transaction().map_err(database)?;
            check_grant(&tx, grant)?;
            Ok(json!(board::read_page(
                &tx,
                &grant.fleet,
                before.as_deref()
            )?))
        }
        "fleet_post" => {
            let post = serde_json::from_value(args).map_err(|e| e.to_string())?;
            publish(context, workspace, grant, operation, post)
        }
        _ => Err("Invalid Fleet tool or arguments".into()),
    }
}

pub(super) fn check_grant(db: &Connection, grant: &FleetAuthority) -> Result<String, String> {
    db.query_row(
        "SELECT f.name FROM fleets f JOIN memberships m ON m.fleet=f.id
         WHERE f.id=? AND f.run=? AND m.id=? AND m.departed=0
         AND (f.closing IS NULL OR json_extract(f.closing,'$.command.action.membership_id')<>m.id)",
        params![grant.fleet, grant.run, grant.membership],
        |row| row.get(0),
    )
    .optional()
    .map_err(database)?
    .ok_or_else(|| "Fleet authority expired".into())
}

fn publish(
    context: super::FleetContext<'_>,
    workspace: &Path,
    grant: &FleetAuthority,
    operation: &str,
    MemberPost {
        mut target,
        body,
        mut files,
    }: MemberPost,
) -> Result<Value, String> {
    if operation.trim().is_empty() {
        return Err("Missing Fleet post operation ID".into());
    }
    if let BoardTarget::Members { membership_ids } = &mut target {
        membership_ids.sort_unstable();
    }
    let id = format!("{POST_PREFIX}{}:{operation}", grant.membership);
    let action = serde_json::to_string(&(grant, &target, &body, &files)).expect("Member post");
    let mut db = existing(context.root)?.ok_or("Fleet authority expired")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database)?;
    check_grant(&tx, grant)?;
    if let Some(prior) = receipt(&tx, &id, &action)? {
        return Ok(json!({"message_id":prior.message_id}));
    }
    for file in &mut files {
        file.resolve(workspace)?;
    }
    let outcome = match board::publish(
        board::Publication {
            db: &tx,
            catalog: context.catalog,
        },
        &grant.fleet,
        &grant.run,
        Some(&grant.membership),
        &target,
        &body,
        files,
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
