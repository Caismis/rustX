use super::{FleetManager, SessionRuntimeManager};
use crate::{
    durable::{InboxStore, SqliteConversationStore},
    local_runtime::{
        peer::{
            self, Access, Intent, Kind, Outcome, Peer, PeerContact, PeerReceipt, PeerStatus,
            Policies, UNAVAILABLE,
        },
        session::SessionCatalog,
    },
    message::types::UserSource,
    runtime::{
        identity::{ConversationId, SessionId},
        local_storage::ProductRoot,
    },
    tools::types::ToolInvocationId,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct PeerAuthority {
    epoch: u64,
    session: SessionId,
    address: String,
}

#[derive(Debug)]
pub(crate) enum PeerSendError {
    Rejected(String),
    Uncertain,
}
impl From<String> for PeerSendError {
    fn from(e: String) -> Self {
        Self::Rejected(e)
    }
}
impl From<&str> for PeerSendError {
    fn from(e: &str) -> Self {
        Self::Rejected(e.into())
    }
}

const PAGE: usize = 50;
type Labels = HashMap<uuid::Uuid, String>;
fn label(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty()
        || s.contains(['/', '\\'])
        || s.chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    Some(s.chars().take(64).collect())
}
fn name(peer: &Peer, labels: &Labels) -> String {
    let title = peer
        .title
        .as_deref()
        .and_then(label)
        .unwrap_or_else(|| format!("Session {}", &peer.address[4..12]));
    match peer
        .workspace
        .and_then(|id| labels.get(&id))
        .and_then(|s| label(s))
    {
        Some(workspace) => format!("{workspace} / {title}"),
        None => title,
    }
}

struct Directory {
    owner: Peer,
    others: HashMap<String, Peer>,
    replies: HashMap<String, i64>,
}
impl Directory {
    fn check(&self, caller: &PeerAuthority) -> Result<(), String> {
        if self.owner.address != caller.address {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }
    fn target(&self, address: &str) -> Result<&Peer, String> {
        self.others.get(address).ok_or_else(|| UNAVAILABLE.into())
    }
    fn readable(&self, address: &str) -> Result<&Peer, String> {
        let peer = self.target(address)?;
        if peer.policy.replies_only {
            return Err(UNAVAILABLE.into());
        }
        Ok(peer)
    }
    fn route(&self, address: &str, steer: bool) -> Result<(&Peer, Option<i64>), String> {
        let target = self.target(address)?;
        if !target.policy.replies_only {
            return Ok((target, None));
        }
        if steer {
            return Err(UNAVAILABLE.into());
        }
        Ok((target, Some(*self.replies.get(address).ok_or(UNAVAILABLE)?)))
    }
    fn status(&self, addresses: Vec<String>) -> PeerStatus {
        let peers = addresses
            .into_iter()
            .filter_map(|session_id| {
                let peer = self.others.get(&session_id)?;
                let start = !peer.policy.replies_only;
                Some(PeerContact {
                    session_id,
                    may: access(peer),
                    source_session_id: start.then(|| peer.id.clone()),
                    source_conversation_id: start.then(|| peer.conversation.clone()),
                })
            })
            .collect();
        PeerStatus {
            address: self.owner.address.clone(),
            conversation_id: self.owner.conversation.clone(),
            replies_only: self.owner.policy.replies_only,
            peers,
        }
    }
    fn page(&self, labels: &Labels, cursor: Option<&str>) -> Result<Value, String> {
        let after = cursor
            .map(|raw| {
                let mut parts = raw.split(':');
                let owner = parts.next()?;
                let at = parts.next()?.parse::<i64>().ok()?;
                let id = parts.next()?;
                (owner == self.owner.address && parts.next().is_none() && !id.is_empty())
                    .then_some((at, id))
            })
            .map(|v| v.ok_or("Invalid session cursor"))
            .transpose()?;
        let mut rows: Vec<_> = self
            .others
            .values()
            .filter(|p| {
                after.is_none_or(|(at, id)| {
                    p.activity < at || p.activity == at && p.address.as_str() > id
                })
            })
            .collect();
        rows.sort_unstable_by_key(|p| (std::cmp::Reverse(p.activity), &p.address));
        let mut result = json!({"sessions":rows.iter().take(PAGE).map(|p|json!({"session_id":p.address,"name":name(p,labels),"may":access(p)})).collect::<Vec<_>>()});
        if rows.len() > PAGE {
            let last = rows[PAGE - 1];
            result["next"] = json!(format!(
                "{}:{}:{}",
                self.owner.address, last.activity, last.address
            ));
        }
        Ok(result)
    }
}
fn access(p: &Peer) -> Access {
    if p.policy.replies_only {
        Access::Reply
    } else {
        Access::Start
    }
}

impl FleetManager {
    pub(crate) fn peer_current(&self, root: &ProductRoot, caller: &PeerAuthority) -> bool {
        if (self.registry)().is_none() {
            return false;
        }
        peer::open(root).and_then(|db|db.query_row(
          "SELECT coalesce((SELECT epoch FROM peer_policy WHERE session=?1),0)=?2 AND NOT EXISTS(SELECT 1 FROM memberships WHERE session=?1 AND departed=0)",
          rusqlite::params![caller.session.as_str(),caller.epoch],|r|r.get(0)).map_err(|_|UNAVAILABLE.to_string())).unwrap_or(false)
    }
    pub(crate) fn peer_authority(
        &self,
        root: &ProductRoot,
        session: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<PeerAuthority>, String> {
        if (self.registry)().is_none() {
            return Ok(None);
        }
        let Some(catalog) = SessionCatalog::read_under_guard(root).map_err(|_| UNAVAILABLE)? else {
            return Ok(None);
        };
        let db = peer::open(root)?;
        Ok(catalog
            .peer(session, &Policies::read(&db)?)
            .filter(|p| p.conversation == *conversation)
            .map(|p| PeerAuthority {
                epoch: p.policy.epoch,
                session: p.id,
                address: p.address,
            }))
    }
    fn labels(&self) -> Result<Labels, String> {
        Ok(self
            .driver()?
            .list_workspaces()
            .map_err(|_| UNAVAILABLE)?
            .into_iter()
            .map(|w| (w.id, w.display_name))
            .collect())
    }
    fn directory(
        &self,
        catalog: &SessionCatalog,
        id: &SessionId,
    ) -> Result<Option<Directory>, String> {
        let db = peer::open(&catalog.product)?;
        let policies = Policies::read(&db)?;
        let Some(owner) = catalog.peer(id, &policies) else {
            return Ok(None);
        };
        let replies = peer::grants(&db, &owner.address)?;
        let registry = (self.registry)().ok_or(UNAVAILABLE)?;
        let mut others: HashMap<_, _> = catalog
            .peers(&policies)
            .filter(|p| p.id != *id && (!p.policy.replies_only || replies.contains_key(&p.address)))
            .map(|p| (p.address.clone(), p))
            .collect();
        let state = registry.0.lock().expect("registry mutex");
        if state.check_session(id, &owner.conversation).is_err() {
            return Ok(None);
        }
        others.retain(|_, p| state.check_session(&p.id, &p.conversation).is_ok());
        Ok(Some(Directory {
            owner,
            others,
            replies,
        }))
    }
    fn authorized(
        &self,
        catalog: &SessionCatalog,
        caller: &PeerAuthority,
    ) -> Result<Directory, String> {
        let dir = self
            .directory(catalog, &caller.session)?
            .ok_or(UNAVAILABLE)?;
        dir.check(caller)?;
        Ok(dir)
    }
    pub(crate) async fn peer_status(
        &self,
        id: &SessionId,
        addresses: Vec<String>,
    ) -> Result<Option<PeerStatus>, String> {
        if addresses.len() > PAGE {
            return Err("Too many session addresses".into());
        }
        let catalog = self.catalog.lock().await;
        Ok(self.directory(&catalog, id)?.map(|d| d.status(addresses)))
    }
    pub(crate) async fn set_inbox(
        &self,
        id: &SessionId,
        address: &str,
        only: bool,
    ) -> Result<PeerStatus, String> {
        let catalog = self.catalog.lock().await;
        let mut dir = self.directory(&catalog, id)?.ok_or(UNAVAILABLE)?;
        if dir.owner.address != address {
            return Err(UNAVAILABLE.into());
        }
        peer::set_inbox(&peer::open(&catalog.product)?, id, only)?;
        dir.owner.policy.replies_only = only;
        Ok(dir.status(vec![]))
    }
    pub(crate) async fn peer_list(
        &self,
        caller: &PeerAuthority,
        cursor: Option<String>,
    ) -> Result<Value, String> {
        let labels = self.labels()?;
        let catalog = self.catalog.lock().await;
        self.authorized(&catalog, caller)?
            .page(&labels, cursor.as_deref())
    }
    pub(crate) async fn peer_answer(
        &self,
        caller: &PeerAuthority,
        session_id: String,
        entries: usize,
    ) -> Result<Value, String> {
        if !(1..=100).contains(&entries) {
            return Err("Expected 1 to 100 entries".into());
        }
        let target = {
            let catalog = self.catalog.lock().await;
            self.authorized(&catalog, caller)?
                .readable(&session_id)?
                .clone()
        };
        let manager = self.driver()?;
        let (working, answers) = manager.read_answers(&target, entries).await?;
        #[cfg(test)]
        manager
            .probe(&target.conversation)
            .peer_answer_ready
            .park()
            .await;
        let catalog = self.catalog.lock().await;
        let dir = self.authorized(&catalog, caller)?;
        if dir.readable(&session_id)?.policy.revision != target.policy.revision {
            return Err(UNAVAILABLE.into());
        }
        let answers: Vec<_> = answers
            .into_iter()
            .map(|answer| {
                let author = match answer.author {
                    Some(UserSource::Human) => json!({"kind":"human"}),
                    Some(UserSource::Session { session_id, .. })
                        if dir.others.contains_key(&session_id)
                            || session_id == dir.owner.address =>
                    {
                        json!({"kind":"session","session_id":session_id})
                    }
                    Some(UserSource::Session { .. }) => json!({"kind":"session"}),
                    Some(_) => json!({"kind":"other"}),
                    None => Value::Null,
                };
                let mut data = json!({"author":author,"text":answer.text,"at":answer.at});
                if answer.truncated {
                    data["truncated"] = json!(true);
                }
                data
            })
            .collect();
        Ok(json!({"state":if working{"working"}else{"idle"},"answers":answers}))
    }
}

impl SessionRuntimeManager {
    async fn read_answers(
        &self,
        target: &Peer,
        entries: usize,
    ) -> Result<(bool, Vec<rustx_durable::PeerAnswer>), String> {
        use super::status::ThreadRuntimeStatus;
        const LIMIT: usize = crate::observation::content::CONTENT_READ_MAX_BYTES as usize;
        for _ in 0..3 {
            let before = self
                .thread_statuses(vec![target.conversation.clone()])
                .await
                .map_err(|_| UNAVAILABLE)?;
            let result = match before[0].status {
                ThreadRuntimeStatus::NotLoaded => {
                    let result = self
                        .sessions
                        .cold_peer_answers(target, entries, LIMIT)
                        .await?;
                    let Some(result) = result else { continue };
                    result
                }
                ThreadRuntimeStatus::SystemError => return Err(UNAVAILABLE.into()),
                status => {
                    let Some(runtime) = self.configuration_runtime(&target.id) else {
                        continue;
                    };
                    if runtime.conversation_id() != &target.conversation {
                        return Err(UNAVAILABLE.into());
                    }
                    let answers =
                        tokio::task::spawn_blocking(move || runtime.peer_answers(entries, LIMIT))
                            .await
                            .map_err(|_| UNAVAILABLE)?
                            .map_err(|_| UNAVAILABLE)?;
                    (
                        matches!(status, ThreadRuntimeStatus::Active { .. }),
                        answers,
                    )
                }
            };
            if before
                == self
                    .thread_statuses(vec![target.conversation.clone()])
                    .await
                    .map_err(|_| UNAVAILABLE)?
            {
                return Ok(result);
            }
        }
        Err(UNAVAILABLE.into())
    }
}

impl FleetManager {
    pub(crate) async fn peer_reply(
        &self,
        id: &SessionId,
        address: String,
        target: String,
        message: String,
        request_id: String,
    ) -> Result<PeerReceipt, PeerSendError> {
        if request_id.trim().is_empty() || request_id.len() > 128 {
            return Err("Invalid reply identity".into());
        }
        let caller = PeerAuthority {
            epoch: self
                .directory(&*self.catalog.lock().await, id)?
                .ok_or(UNAVAILABLE)?
                .owner
                .policy
                .epoch,
            session: id.clone(),
            address,
        };
        self.send(
            &caller,
            peer::digest(("client", &caller, &request_id)),
            target,
            message,
            false,
        )
        .await
    }
    pub(crate) async fn peer_send(
        &self,
        caller: &PeerAuthority,
        operation: &ToolInvocationId,
        session_id: String,
        message: String,
        steer: bool,
    ) -> Result<Value, PeerSendError> {
        let receipt = self
            .send(
                caller,
                peer::digest(("tool", caller, operation)),
                session_id.clone(),
                message,
                steer,
            )
            .await?;
        Ok(
            json!({"as":receipt.r#as,"message_id":receipt.message_id,"delivery":receipt.delivery,"session_id":session_id}),
        )
    }
    async fn send(
        &self,
        caller: &PeerAuthority,
        key: String,
        address: String,
        message: String,
        steer: bool,
    ) -> Result<PeerReceipt, PeerSendError> {
        if message.trim().is_empty() {
            return Err("Expected nonblank message".into());
        }
        let intent = Intent {
            key: format!("peer:{key}"),
            sender: caller.address.clone(),
            target: address,
            payload: peer::digest((&message, steer)),
        };
        let manager = self.driver()?;
        let target = {
            let catalog = self.catalog.lock().await;
            let dir = self.authorized(&catalog, caller)?;
            let db = peer::open(&catalog.product)?;
            if let Some(prior) = replay(&catalog, &db, &dir, &intent)? {
                return Ok(prior);
            }
            dir.route(&intent.target, steer)?.0.clone()
        };
        let expected = if steer {
            manager
                .configuration_runtime(&target.id)
                .and_then(|r| r.current_peer_attempt())
        } else {
            None
        };
        let identity = manager
            .load(&target.id, None)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if identity.conversation_id() != &target.conversation {
            return Err(UNAVAILABLE.into());
        }
        let lease = identity
            .client()
            .admit_operation()
            .map_err(|_| UNAVAILABLE)?;
        let labels = self.labels()?;
        let this = self.clone();
        let caller = caller.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let native = identity
                .resident
                .upgrade()
                .and_then(|r| r.shutdown_runtime())
                .ok_or(UNAVAILABLE)?;
            // The same catalog gate fences membership, retirement and competing writers.
            // No writer can outlive this section, even when its caller disconnects.
            let catalog = this.catalog.blocking_lock();
            let dir = this.authorized(&catalog, &caller)?;
            let db = peer::open(&catalog.product)?;
            if let Some(prior) = replay(&catalog, &db, &dir, &intent)? {
                return Ok(prior);
            }
            let (recipient, reply) = dir.route(&intent.target, steer)?;
            if recipient.policy.revision != target.policy.revision {
                return Err(UNAVAILABLE.into());
            }
            let kind = if reply.is_some() {
                Kind::Reply
            } else {
                Kind::Message
            };
            intent.reserve(&db, &caller.session, &recipient.id, reply)?;
            #[cfg(test)]
            crash_reply(kind, "reserved");
            let accepted = match native.accept_peer(
                &intent.key,
                &intent.sender,
                &name(&dir.owner, &labels),
                &message,
                expected.as_ref(),
            ) {
                Ok(receipt) => Some(receipt),
                Err(_) => native
                    .lookup_peer(&intent.key)
                    .map_err(|_| PeerSendError::Uncertain)?,
            };
            #[cfg(test)]
            if accepted.is_some() {
                crash_reply(kind, "accepted");
            }
            peer::settle(&db, &intent.key, kind, accepted)
                .map_err(|_| PeerSendError::Uncertain)?
                .ok_or_else(|| UNAVAILABLE.into())
        })
        .await
        .map_err(|_| PeerSendError::Uncertain)?
    }
}

fn replay(
    catalog: &SessionCatalog,
    db: &rusqlite::Connection,
    dir: &Directory,
    intent: &Intent,
) -> Result<Option<PeerReceipt>, PeerSendError> {
    match intent.lookup(db)? {
        None => Ok(None),
        Some(Outcome::Rejected) => Err(UNAVAILABLE.into()),
        Some(Outcome::Pending) => reconcile(catalog, db, &intent.key)
            .map_err(|_| PeerSendError::Uncertain)?
            .map(Some)
            .ok_or_else(|| UNAVAILABLE.into()),
        Some(Outcome::Accepted(mut receipt)) => {
            if receipt.delivery == peer::Delivery::Steered {
                let target = dir.target(&intent.target)?;
                let current = target_receipt(catalog, target, &intent.key)
                    .map_err(|_| PeerSendError::Uncertain)?
                    .ok_or(PeerSendError::Uncertain)?;
                if current.message_id.as_str() != receipt.message_id {
                    return Err(PeerSendError::Uncertain);
                }
                if !current.steering {
                    receipt.delivery = peer::Delivery::Queued;
                }
            }
            Ok(Some(receipt))
        }
    }
}

fn reconcile(
    catalog: &SessionCatalog,
    db: &rusqlite::Connection,
    key: &str,
) -> Result<Option<PeerReceipt>, String> {
    let pending = peer::pending(db)?
        .into_iter()
        .find(|p| p.key == key)
        .ok_or(UNAVAILABLE)?;
    let target = catalog
        .peer(&pending.session, &Policies::read(db)?)
        .ok_or(UNAVAILABLE)?;
    if target.address != pending.address {
        return Err(UNAVAILABLE.into());
    }
    let receipt = target_receipt(catalog, &target, key)?;
    peer::settle(db, key, pending.kind, receipt)
}

fn target_receipt(
    catalog: &SessionCatalog,
    target: &Peer,
    key: &str,
) -> Result<Option<rustx_durable::PeerReceipt>, String> {
    let access = catalog
        .acquire_read(&target.id, None)
        .map_err(|_| UNAVAILABLE)?;
    if access.conversation_id != target.conversation {
        return Err(UNAVAILABLE.into());
    }
    let store =
        SqliteConversationStore::open_existing(access.conversation_id, &access.database_path)
            .map_err(|_| UNAVAILABLE)?
            .with_lifecycle(access.allocation);
    store.lookup_peer(key).map_err(|_| UNAVAILABLE.into())
}

impl SessionRuntimeManager {
    pub(super) async fn recover_peer_sends(&self) {
        let catalog = self.sessions.catalog.clone();
        let result = tokio::task::spawn_blocking(move || {
            let catalog = catalog.blocking_lock();
            if !catalog.product.root().join("fleet.sqlite3").exists() {
                return Ok(());
            }
            let db = peer::open(&catalog.product)?;
            for row in peer::pending(&db)? {
                if reconcile(&catalog, &db, &row.key).is_err() {
                    eprintln!("Session receipt remains uncertain");
                }
            }
            Ok::<_, String>(())
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            eprintln!("Session receipt recovery unavailable");
        }
    }
}

#[cfg(test)]
fn crash_reply(kind: Kind, stage: &str) {
    if kind == Kind::Reply && std::env::var("RUSTX_TEST_PEER_STOP").as_deref() == Ok(stage) {
        std::process::exit(79)
    }
}
