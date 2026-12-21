use super::{
    Connection, ConversationId, FleetAuthority, OptionalExtension, ProductRoot, SessionId,
    TransactionBehavior, database, existing, params,
};
use crate::local_runtime::session_runtime_manager::status::{FleetObserver, ThreadRuntimeStatus};
use crate::runtime::{conversation_runtime::EffectiveConfiguration, types::ApprovalMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetCardRequest {
    List {
        after: Option<String>,
        limit: Option<u32>,
    },
    Describe {
        membership_id: String,
    },
    Update {
        membership_id: String,
        name: Option<String>,
        duties: Option<String>,
        supplemental: Option<String>,
    },
    #[serde(untagged)]
    Empty {},
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetCardResult {
    pub peers: Vec<AgentCard>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentCard {
    pub membership_id: String,
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
    pub role: Role,
    pub name: String,
    pub claims: Claims,
    pub can_send: bool,
    pub can_receive: bool,
    pub status: NativeStatus,
    pub effective: Option<EffectiveFacts>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Member,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Claims {
    pub duties: Option<String>,
    pub supplemental: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NativeStatus {
    Unavailable,
    NotLoaded,
    Idle,
    Active { approval: bool, user_input: bool },
    SystemError,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EffectiveFacts {
    pub model: Option<String>,
    pub reasoning_level: Option<String>,
    pub mode: ApprovalMode,
    pub description: Option<String>,
    pub skills: Vec<Capability>,
    pub workflows: Option<Vec<Capability>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Capability {
    pub name: String,
    pub description: String,
}

impl From<EffectiveConfiguration> for EffectiveFacts {
    fn from(config: EffectiveConfiguration) -> Self {
        let resources = config.resources;
        let profile = resources.root_profile();
        let model = config
            .model
            .effective
            .filter(|_| config.model.unavailable.is_none());
        let reasoning_level = model.as_ref().and_then(|model| {
            let params = &model.request_params;
            params
                .get("reasoning_effort")
                .or_else(|| params.get("reasoning")?.get("effort"))?
                .as_str()
                .map(str::to_owned)
        });
        Self {
            model: model.map(|model| model.model.to_string()),
            reasoning_level,
            mode: config.mode,
            description: profile.map(|root| root.description.clone()),
            skills: resources
                .capability()
                .model_skill_entries()
                .iter()
                .map(|entry| Capability {
                    name: entry.name.clone(),
                    description: entry.description.clone(),
                })
                .collect(),
            workflows: profile.and_then(|root| {
                root.workflows
                    .iter()
                    .map(|id| {
                        let program = resources.workflows().get(id)?;
                        Some(Capability {
                            name: id.to_string(),
                            description: program.description().to_owned(),
                        })
                    })
                    .collect()
            }),
        }
    }
}

impl AgentCard {
    fn observe(&mut self, observer: &FleetObserver, detail: bool) {
        if let Some((status, config)) =
            observer.observe(&self.session_id, &self.conversation_id, detail)
        {
            self.status = match status {
                ThreadRuntimeStatus::NotLoaded => NativeStatus::NotLoaded,
                ThreadRuntimeStatus::Idle => NativeStatus::Idle,
                ThreadRuntimeStatus::Active {
                    approval,
                    user_input,
                } => NativeStatus::Active {
                    approval,
                    user_input,
                },
                ThreadRuntimeStatus::SystemError => NativeStatus::SystemError,
            };
            self.effective = config.map(Into::into);
        }
    }
}

pub(crate) fn info(
    root: &ProductRoot,
    observer: &FleetObserver,
    grant: &FleetAuthority,
) -> Result<Value, String> {
    let (name, result) = query(
        root,
        observer,
        &grant.fleet,
        Some(grant),
        FleetCardRequest::Describe {
            membership_id: grant.membership.clone(),
        },
    )?;
    Ok(
        json!({"fleet_id":grant.fleet, "fleet_name":name, "run_id":grant.run,
        "membership_id":grant.membership, "role":Role::Member, "card":result.peers[0]}),
    )
}

pub(crate) fn request(
    root: &ProductRoot,
    observer: &FleetObserver,
    fleet_id: &str,
    grant: Option<&FleetAuthority>,
    request: FleetCardRequest,
) -> Result<FleetCardResult, String> {
    query(root, observer, fleet_id, grant, request).map(|(_, result)| result)
}

fn query(
    root: &ProductRoot,
    observer: &FleetObserver,
    fleet_id: &str,
    grant: Option<&FleetAuthority>,
    request: FleetCardRequest,
) -> Result<(String, FleetCardResult), String> {
    let mut db = existing(root)?.ok_or("Fleet unavailable")?;
    let behavior = if matches!(request, FleetCardRequest::Update { .. }) {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    };
    let tx = db.transaction_with_behavior(behavior).map_err(database)?;
    let viewer = grant.map(|g| g.membership.as_str());
    let (name, revision): (String, i64) = tx
        .query_row(
            "SELECT name,revision FROM fleets f WHERE id=?1 AND closing IS NULL AND
         (?2 IS NULL OR (f.id=?3 AND f.run=?4 AND EXISTS(
            SELECT 1 FROM memberships WHERE fleet=f.id AND id=?2 AND departed=0)))",
            params![
                fleet_id,
                viewer,
                grant.map(|g| &g.fleet),
                grant.map(|g| &g.run)
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(database)?
        .ok_or("Fleet authority expired")?;
    let (target, after, limit) = match request {
        FleetCardRequest::List { after, limit } => (None, after, limit.unwrap_or(50)),
        FleetCardRequest::Empty {} => (None, None, 50),
        FleetCardRequest::Describe { membership_id } => (Some(membership_id), None, 1),
        FleetCardRequest::Update {
            membership_id,
            name,
            duties,
            supplemental,
        } => {
            if viewer.is_some_and(|id| id != membership_id || name.is_some() || duties.is_some()) {
                return Err("Members may only update their own supplemental description".into());
            }
            if name.is_none() && duties.is_none() && supplemental.is_none() {
                return Err("Missing card changes".into());
            }
            for (value, max) in [(&name, 128), (&duties, 1024), (&supplemental, 2048)] {
                if value
                    .as_ref()
                    .is_some_and(|text| text.chars().count() > max || text.contains('\0'))
                {
                    return Err("Invalid card field".into());
                }
            }
            tx.execute(
                "INSERT INTO member_claims(membership,name,duties,supplemental)
                SELECT id,NULLIF(?3,''),NULLIF(?4,''),NULLIF(?5,'') FROM memberships
                WHERE fleet=?1 AND id=?2 AND departed=0
                ON CONFLICT(membership) DO UPDATE SET
                name=CASE WHEN ?3 IS NULL THEN name ELSE excluded.name END,
                duties=CASE WHEN ?4 IS NULL THEN duties ELSE excluded.duties END,
                supplemental=CASE WHEN ?5 IS NULL THEN supplemental ELSE excluded.supplemental END",
                params![
                    fleet_id,
                    membership_id,
                    name.as_deref().map(str::trim),
                    duties.as_deref().map(str::trim),
                    supplemental.as_deref().map(str::trim)
                ],
            )
            .map_err(database)?;
            (Some(membership_id), None, 1)
        }
    };
    if !(1..=100).contains(&limit) {
        return Err("Card page size must be 1 to 100".into());
    }
    // Bound escaped claims even when the caller asks for a larger page.
    let limit = limit.min(40);
    let mut result = roster(
        &tx,
        fleet_id,
        viewer,
        target.as_deref(),
        after.as_deref(),
        limit,
    )?;
    tx.commit().map_err(database)?;
    for card in &mut result.peers {
        card.observe(observer, target.is_some());
        if card.effective.is_some()
            && serde_json::to_vec(&card).expect("AgentCard").len() > 900 * 1024
        {
            card.effective = None;
        }
    }
    // Membership and Run changes advance the Fleet revision. Never hold SQLite locks
    // while reading native state, or release facts collected across a change.
    let current: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM fleets WHERE id=? AND revision=? AND closing IS NULL)",
            params![fleet_id, revision],
            |row| row.get(0),
        )
        .map_err(database)?;
    if !current {
        return Err("Fleet changed. Refresh before reading cards.".into());
    }
    Ok((name, result))
}

fn roster(
    db: &Connection,
    fleet: &str,
    viewer: Option<&str>,
    target: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<FleetCardResult, String> {
    let cursor: i64 = match after {
        Some(id) => db
            .query_row(
                "SELECT rowid FROM memberships WHERE fleet=? AND id=?",
                params![fleet, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(database)?
            .ok_or("Invalid card cursor")?,
        None => 0,
    };
    let mut stmt = db.prepare("SELECT m.id,m.session,m.conversation,COALESCE(c.name,m.session),c.duties,c.supplemental,
        EXISTS(SELECT 1 FROM edges WHERE fleet=?1 AND source=?2 AND target=m.id),
        EXISTS(SELECT 1 FROM edges WHERE fleet=?1 AND source=m.id AND target=?2)
        FROM memberships m LEFT JOIN member_claims c ON c.membership=m.id
        WHERE m.fleet=?1 AND m.departed=0 AND m.rowid>?3
        AND ((?4 IS NULL AND m.id IS NOT ?2) OR m.id=?4) ORDER BY m.rowid LIMIT ?5").map_err(database)?;
    let mut rows = stmt
        .query(params![fleet, viewer, cursor, target, limit + 1])
        .map_err(database)?;
    let mut peers = Vec::new();
    while let Some(row) = rows.next().map_err(database)? {
        peers.push(AgentCard {
            membership_id: row.get(0).map_err(database)?,
            session_id: SessionId::parse(row.get::<_, String>(1).map_err(database)?)
                .map_err(|_| "Invalid stored binding")?,
            conversation_id: ConversationId::parse(row.get::<_, String>(2).map_err(database)?)
                .map_err(|_| "Invalid stored binding")?,
            role: Role::Member,
            name: row.get(3).map_err(database)?,
            claims: Claims {
                duties: row.get(4).map_err(database)?,
                supplemental: row.get(5).map_err(database)?,
            },
            can_send: row.get(6).map_err(database)?,
            can_receive: row.get(7).map_err(database)?,
            status: NativeStatus::Unavailable,
            effective: None,
        });
    }
    if target.is_some() && peers.is_empty() {
        return Err("Membership unavailable".into());
    }
    let next = if peers.len() > limit as usize {
        peers.pop();
        peers.last().map(|card| card.membership_id.clone())
    } else {
        None
    };
    Ok(FleetCardResult { peers, next })
}

#[cfg(test)]
mod tests;
