//! The Session's selected node, the new branch and its first input have one
//! visibility point. Node bodies belong to the product, never to the driver.

use super::{Session, SessionReader, sqlite_error, storage};
use crate::{AcceptedInbound, InboundDraft, StoreError as Error};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use rustx_identity::{SessionId, SessionNodeId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TreeHead {
    pub revision: u64,
    pub ownership_generation: u64,
    pub active: SessionNodeId,
    pub selected_at: DateTime<Utc>,
}

pub enum BranchCommit {
    Publish {
        update: TreeUpdate,
        input: Option<Box<InboundDraft>>,
    },
    Reserve(String),
    #[cfg(any(test, feature = "test-hooks"))]
    Fixture(Option<Box<InboundDraft>>),
}

pub struct TreeUpdate {
    session: SessionId,
    head: TreeHead,
    nodes: Vec<(SessionNodeId, String)>,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err transfers the SQLite error"
)]
fn sql(error: rusqlite::Error) -> Error {
    sqlite_error(&error, format!("session tree: {error}"))
}

impl TreeUpdate {
    pub fn new<'a, T: Serialize + 'a>(
        session: SessionId,
        head: TreeHead,
        nodes: impl IntoIterator<Item = (&'a SessionNodeId, &'a T)>,
    ) -> Result<Self, Error> {
        let nodes = nodes
            .into_iter()
            .map(|(id, node)| {
                serde_json::to_string(node)
                    .map(|body| (id.clone(), body))
                    .map_err(|e| storage(e.to_string()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            session,
            head,
            nodes,
        })
    }

    pub(super) fn persist(self, db: &Connection) -> Result<(), Error> {
        let head = serde_json::to_string(&self.head).map_err(|e| storage(e.to_string()))?;
        let revision = self.head.revision;
        let changed = if revision == 1 {
            db.execute(
                "INSERT INTO session_records(kind,key,record)
                 VALUES('tree_head',?1,?2)
                 ON CONFLICT(kind,key) DO UPDATE
                 SET record=excluded.record WHERE session_records.record=excluded.record",
                params![self.session.as_str(), head],
            )
        } else {
            db.execute(
                "UPDATE session_records SET record=?2
                 WHERE kind='tree_head' AND key=?1 AND record->>'$.revision'=?3",
                params![self.session.as_str(), head, revision.saturating_sub(1)],
            )
        }
        .map_err(sql)?;
        if changed != 1 {
            return Err(Error::InvalidReference("stale session tree".into()));
        }
        if !self.nodes.is_empty() {
            let mut save = db
                .prepare(
                    "INSERT INTO session_records(kind,key,record)
                 VALUES('tree_node',?1,?2)
                 ON CONFLICT(kind,key) DO UPDATE SET record=excluded.record",
                )
                .map_err(sql)?;
            for (id, body) in self.nodes {
                save.execute(params![id.as_str(), body]).map_err(sql)?;
            }
        }
        Ok(())
    }
}

pub struct StoredTree<T> {
    pub head: TreeHead,
    pub nodes: Vec<T>,
    pub activity: Option<DateTime<Utc>>,
    pub conversations: Vec<super::archive::SessionConversation>,
}

impl SessionReader {
    pub fn read_tree<T: DeserializeOwned>(
        path: &Path,
        session: &SessionId,
    ) -> Result<StoredTree<T>, Error> {
        let db = super::schema::open_readonly_wal_connection(path, None)?;
        read_tree(db, session)
    }
}

impl Session {
    pub fn recover_tree<T: DeserializeOwned>(
        path: &Path,
        session: &SessionId,
    ) -> Result<StoredTree<T>, Error> {
        let db = super::schema::open_session_file(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            None,
        )?;
        super::writer_busy_policy(&db).map_err(sql)?;
        super::schema::enable_wal(&db)?;
        read_tree(db, session)
    }
}

fn read_tree<T: DeserializeOwned>(
    mut db: Connection,
    session: &SessionId,
) -> Result<StoredTree<T>, Error> {
    let tx = db.transaction().map_err(sql)?;
    let head: String = tx
        .query_row(
            "SELECT record FROM session_records WHERE kind='tree_head' AND key=?1",
            [session.as_str()],
            |row| row.get(0),
        )
        .map_err(sql)?;
    let head = serde_json::from_str(&head).map_err(|e| storage(e.to_string()))?;
    let mut query = tx
        .prepare(
            "SELECT n.record,h.activity_max_seconds,h.activity_max_nanos
             FROM session_records n LEFT JOIN conversations c ON c.key=n.record->>'$.conversation_id'
             LEFT JOIN human_marks h ON h.conversation_id=c.id AND h.message_ordinal=(
                 SELECT message_ordinal FROM human_marks INDEXED BY human_marks_activity
                 WHERE conversation_id=c.id AND activity_max_seconds IS NOT NULL
                 ORDER BY message_ordinal DESC LIMIT 1
             ) WHERE n.kind='tree_node'",
        )
        .map_err(sql)?;
    let mut activity = None;
    let mut nodes = Vec::new();
    let mut rows = query.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let body = row
            .get_ref(0)
            .map_err(sql)?
            .as_str()
            .map_err(|e| storage(e.to_string()))?;
        nodes.push(serde_json::from_str(body).map_err(|e| storage(e.to_string()))?);
        if let Some(seconds) = row.get::<_, Option<i64>>(1).map_err(sql)? {
            let time = DateTime::from_timestamp(seconds, row.get(2).map_err(sql)?)
                .ok_or_else(|| storage("invalid prompt timestamp"))?;
            activity = activity.max(Some(time));
        }
    }
    let conversations = super::archive::read_session_conversations(&tx)?;
    Ok(StoredTree {
        head,
        nodes,
        activity,
        conversations,
    })
}

impl Session {
    pub fn publish_tree(
        &self,
        update: TreeUpdate,
        input: Option<InboundDraft>,
    ) -> Result<Option<AcceptedInbound>, Error> {
        let owner = self.clone();
        self.write_batch(move |tx| {
            update.persist(tx)?;
            input
                .map(|draft| super::inbox::accept_inbound_tx(&owner, tx, draft))
                .transpose()
        })
    }
}
