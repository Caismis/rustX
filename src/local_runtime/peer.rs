use crate::runtime::identity::{ConversationId, SessionId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PeerStatus {
    pub conversation_id: ConversationId,
    pub address: String,
    pub replies_only: bool,
    pub peers: Vec<PeerContact>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PeerContact {
    pub session_id: String,
    pub may: Access,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<SessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_conversation_id: Option<ConversationId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Start,
    Reply,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PeerReceipt {
    pub r#as: Kind,
    pub message_id: String,
    pub delivery: Delivery,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Message,
    Reply,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Accepted,
    Queued,
    Steered,
}

use super::session::SessionCatalog;
use crate::runtime::local_storage::ProductRoot;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

pub(super) const UNAVAILABLE: &str = "Session unavailable";
pub(super) fn digest(value: impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&value).expect("peer identity"))
    )
}

pub(super) fn open(root: &ProductRoot) -> Result<Connection, String> {
    super::fleet::open(&root.root().join("fleet.sqlite3"))
}

pub(super) fn address(
    id: &SessionId,
    conversation: &ConversationId,
    generation: u64,
    epoch: u64,
) -> String {
    format!("ses_{}", digest((id, conversation, generation, epoch)))
}

#[derive(Debug)]
pub(super) struct Authorities {
    root: ProductRoot,
    live: Arc<RwLock<Arc<super::session::CatalogLiveIndex>>>,
    connection: Mutex<Option<Connection>>,
}

impl Authorities {
    pub fn new(catalog: &SessionCatalog) -> Self {
        Self {
            root: catalog.product.clone(),
            live: catalog.live_index_handle(),
            connection: Mutex::default(),
        }
    }

    fn read<T>(
        &self,
        query: impl FnOnce(Option<&Connection>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.connection.lock().expect("authority reader");
        if slot.is_none() {
            *slot = super::fleet::existing(&self.root)?;
        }
        query(slot.as_ref())
    }

    pub fn binding(&self, id: &SessionId) -> Result<Option<ConversationId>, String> {
        self.read(|db| match db {
            Some(db) => super::fleet::bound_conversation(db, id),
            None => Ok(None),
        })
    }

    pub fn grant(
        &self,
        id: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<Grant>, String> {
        let session_grant = |epoch| {
            self.live
                .read()
                .expect("Session directory")
                .peer_identity(id)
                .filter(|(active, _)| *active == conversation)
                .map(|(_, generation)| {
                    Grant::Session(PeerAuthority {
                        session: id.clone(),
                        epoch,
                        address: address(id, conversation, generation, epoch),
                    })
                })
        };
        self.read(|db| {
            let Some(db) = db else {
                return Ok(session_grant(0));
            };
            db.query_row(
                "SELECT m.session IS NOT NULL, f.id, f.run, m.id, coalesce(p.epoch,0)
                 FROM (SELECT ?1 AS session) s
                 LEFT JOIN memberships m ON m.session=s.session AND m.departed=0
                 LEFT JOIN fleets f ON f.id=m.fleet AND m.conversation=?2 AND f.closing IS NULL
                 LEFT JOIN peer_policy p ON p.session=s.session",
                params![id.as_str(), conversation.as_str()],
                |row| {
                    if let Some(run) = row.get::<_, Option<String>>(2)? {
                        return Ok(Some(Grant::Fleet(super::fleet::FleetAuthority {
                            fleet: row.get(1)?,
                            run,
                            membership: row.get(3)?,
                        })));
                    }
                    if row.get::<_, bool>(0)? {
                        return Ok(None);
                    }
                    Ok(session_grant(row.get(4)?))
                },
            )
            .map_err(database)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct PeerAuthority {
    pub epoch: u64,
    pub session: SessionId,
    pub address: String,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Grant {
    Fleet(super::fleet::FleetAuthority),
    Session(PeerAuthority),
}

fn database(_: rusqlite::Error) -> String {
    "Session communication unavailable".into()
}

#[derive(Default, Clone, Copy)]
pub(super) struct Policy {
    pub replies_only: bool,
    pub epoch: u64,
    pub revision: u64,
}

#[derive(Default)]
pub(super) struct Policies {
    policies: HashMap<String, Policy>,
    bound: HashSet<String>,
}

impl Policies {
    pub fn read(db: &Connection) -> Result<Self, String> {
        let mut query = db
            .prepare("SELECT session,replies_only,epoch,revision FROM peer_policy")
            .map_err(database)?;
        let policies = query
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    Policy {
                        replies_only: r.get(1)?,
                        epoch: r.get(2)?,
                        revision: r.get(3)?,
                    },
                ))
            })
            .map_err(database)?
            .collect::<Result<_, _>>()
            .map_err(database)?;
        let mut bindings = db
            .prepare("SELECT session FROM memberships WHERE departed=0")
            .map_err(database)?;
        let bound = bindings
            .query_map([], |r| r.get(0))
            .map_err(database)?
            .collect::<Result<_, _>>()
            .map_err(database)?;
        Ok(Self { policies, bound })
    }
    pub fn get(&self, id: &SessionId) -> Option<Policy> {
        (!self.bound.contains(id.as_str()))
            .then(|| self.policies.get(id.as_str()).copied().unwrap_or_default())
    }
}

pub(super) fn set_inbox(db: &Connection, id: &SessionId, only: bool) -> Result<(), String> {
    db.execute(
        "INSERT INTO peer_policy(session,replies_only,revision) VALUES(?,?,1)
    ON CONFLICT(session) DO UPDATE SET replies_only=excluded.replies_only,revision=revision+1
    WHERE replies_only<>excluded.replies_only",
        params![id.as_str(), only],
    )
    .map_err(database)?;
    Ok(())
}

pub(super) fn grants(db: &Connection, recipient: &str) -> Result<HashMap<String, i64>, String> {
    let mut query = db
        .prepare(
            "SELECT sender,min(seq) FROM peer_sends AS grant_row
    WHERE target=? AND state='accepted' AND reply_to IS NULL AND NOT EXISTS (
        SELECT 1 FROM peer_sends WHERE reply_to=grant_row.seq AND state!='rejected'
    ) AND NOT EXISTS (
        SELECT 1 FROM peer_sends AS hold WHERE hold.sender=grant_row.target
          AND hold.target=grant_row.sender AND hold.state='pending' AND hold.reply_to IS NOT NULL
    ) GROUP BY sender",
        )
        .map_err(database)?;
    query
        .query_map([recipient], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(database)?
        .collect::<Result<_, _>>()
        .map_err(database)
}

#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Pending,
    Rejected,
    Accepted(PeerReceipt),
}

pub(super) struct Intent {
    pub key: String,
    pub sender: String,
    pub target: String,
    pub payload: String,
}

impl Intent {
    pub fn lookup(&self, db: &Connection) -> Result<Option<Outcome>, String> {
        let row = db
            .query_row(
                "SELECT sender,target,payload,state,receipt FROM peer_sends WHERE operation=?",
                [&self.key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(database)?;
        let Some((sender, target, payload, state, receipt)) = row else {
            return Ok(None);
        };
        if sender != self.sender || target != self.target || payload != self.payload {
            return Err("Session operation mismatch".into());
        }
        Ok(Some(match receipt {
            Some(json) => Outcome::Accepted(serde_json::from_str(&json).map_err(|_| UNAVAILABLE)?),
            None if state == "rejected" => Outcome::Rejected,
            None => Outcome::Pending,
        }))
    }

    pub fn reserve(
        &self,
        db: &Connection,
        from: &SessionId,
        to: &SessionId,
        reply_to: Option<i64>,
    ) -> Result<(), String> {
        db.execute("INSERT INTO peer_sends(operation,sender,target,source_session,target_session,payload,reply_to,state)
        VALUES(?,?,?,?,?,?,?,'pending')",params![self.key,self.sender,self.target,from.as_str(),to.as_str(),self.payload,reply_to]).map_err(database)?;
        Ok(())
    }
}

pub(super) fn settle(
    db: &Connection,
    key: &str,
    kind: Kind,
    accepted: Option<rustx_session::PeerReceipt>,
) -> Result<Option<PeerReceipt>, String> {
    let receipt = accepted.map(|r| PeerReceipt {
        r#as: kind,
        message_id: r.message_id.as_str().to_owned(),
        delivery: if r.steering {
            Delivery::Steered
        } else {
            Delivery::Queued
        },
    });
    let state = if receipt.is_some() {
        "accepted"
    } else {
        "rejected"
    };
    let encoded = receipt
        .as_ref()
        .map(|r| serde_json::to_string(r).expect("peer receipt"));
    if db
        .execute(
            "UPDATE peer_sends SET state=?,receipt=? WHERE operation=? AND state='pending'",
            params![state, encoded, key],
        )
        .map_err(database)?
        != 1
        && !db
            .query_row(
                "SELECT state=? AND receipt IS ? FROM peer_sends WHERE operation=?",
                params![state, encoded, key],
                |row| row.get::<_, bool>(0),
            )
            .map_err(database)?
    {
        return Err(UNAVAILABLE.into());
    }
    Ok(receipt)
}

pub(super) struct Pending {
    pub key: String,
    pub session: SessionId,
    pub address: String,
    pub kind: Kind,
}

pub(super) fn pending(db: &Connection) -> Result<Vec<Pending>, String> {
    let mut q=db.prepare("SELECT operation,target_session,target,reply_to IS NOT NULL FROM peer_sends WHERE state='pending'").map_err(database)?;
    q.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get::<_, String>(1)?,
            row.get(2)?,
            row.get::<_, bool>(3)?,
        ))
    })
    .map_err(database)?
    .map(|r| {
        let (key, id, address, reply) = r.map_err(database)?;
        Ok(Pending {
            key,
            session: SessionId::parse(id).map_err(|_| UNAVAILABLE)?,
            address,
            kind: if reply { Kind::Reply } else { Kind::Message },
        })
    })
    .collect()
}

pub(crate) fn valid_input(
    root: &ProductRoot,
    conversation: &ConversationId,
    key: &str,
    receipt: &rustx_session::PeerReceipt,
) -> Result<bool, String> {
    let catalog = SessionCatalog::read_under_guard(root)
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)?;
    let db = open(root)?;
    let Some((from, to, sender, target, pending, reply)) = db.query_row(
        "SELECT source_session,target_session,sender,target,state='pending',reply_to IS NOT NULL FROM peer_sends WHERE operation=? AND state!='rejected'",
        [key],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?,r.get::<_,bool>(4)?,r.get::<_,bool>(5)?)),
    ).optional().map_err(database)? else {
        return Ok(false);
    };
    let policies = Policies::read(&db)?;
    let Some(origin) = catalog.peer(&SessionId::parse(from).map_err(|_| UNAVAILABLE)?, &policies)
    else {
        return Ok(false);
    };
    let Some(receiver) = catalog.peer(&SessionId::parse(to).map_err(|_| UNAVAILABLE)?, &policies)
    else {
        return Ok(false);
    };
    if receiver.conversation != *conversation
        || sender != origin.address
        || target != receiver.address
    {
        return Ok(false);
    }
    if pending {
        settle(
            &db,
            key,
            if reply { Kind::Reply } else { Kind::Message },
            Some(receipt.clone()),
        )?;
    }
    Ok(true)
}

#[derive(Clone)]
pub(super) struct Peer {
    pub id: SessionId,
    pub conversation: ConversationId,
    pub address: String,
    pub policy: Policy,
    pub activity: i64,
    pub workspace: Option<uuid::Uuid>,
    pub title: Option<String>,
}
