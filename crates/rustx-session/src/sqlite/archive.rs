//! Read barriers and immutable prefixes of the existing `SQLite` authorities.
use super::Session;
use rusqlite::params;
use rustx_identity::{AgentId, ConversationId};
use serde::Serialize;
use std::io;

#[derive(Debug, Clone)]
pub struct SessionConversation {
    pub id: ConversationId,
    pub parent: Option<ConversationId>,
    pub agent: Option<AgentId>,
}

/// Native immutable append frontiers. Request/audit rowids are insertion order,
/// not a new persisted identity; only their immutable bodies are exported.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ConversationArchiveFrontiers {
    pub journal: i64,
    pub messages: i64,
    pub surface: i64,
    pub requests: i64,
    /// Historical projection activation prefix, independent of canonical commits.
    pub projections: i64,
    pub projection_head: Option<rustx_identity::CheckpointId>,
}

pub fn error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

pub(super) fn read_session_conversations(
    connection: &rusqlite::Connection,
) -> Result<Vec<SessionConversation>, super::StoreError> {
    let sql = "SELECT child.key,parent.key,child.record->>'$.owner_agent' FROM conversations child
        LEFT JOIN conversations parent ON parent.id=child.owner_conversation_id
        WHERE child.retired_at IS NULL AND json_type(child.record,'$.event_seq')='integer'";
    let mut statement = connection
        .prepare(sql)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let sql_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(sql_error)?
        .map(|row| {
            let (id, parent, agent) = row.map_err(sql_error)?;
            let invalid =
                |detail| super::storage(format!("invalid Session directory identity: {detail}"));
            Ok(SessionConversation {
                id: ConversationId::parse(id).map_err(invalid)?,
                parent: parent
                    .map(ConversationId::parse)
                    .transpose()
                    .map_err(invalid)?,
                agent: agent.map(AgentId::new),
            })
        })
        .collect()
}

impl super::SessionReader {
    /// Read the Session directory on a read-only WAL connection without opening a writer.
    pub fn read_session_conversations(
        path: &std::path::Path,
    ) -> Result<Vec<SessionConversation>, super::StoreError> {
        let connection = super::schema::open_readonly_wal_connection(path, None)?;
        read_session_conversations(&connection)
    }
}

impl Session {
    /// Read the Session directory with one SQLite snapshot.
    pub fn session_conversations(&self) -> Result<Vec<SessionConversation>, super::StoreError> {
        let connection = self.lock()?;
        read_session_conversations(&connection)
    }

    /// Existing, bound WAL access solely for short archive writer exclusion.
    /// No creation, journal conversion or application recovery is permitted.
    pub fn open_for_archive(
        conversation_id: rustx_identity::ConversationId,
        path: &std::path::Path,
    ) -> Result<Self, super::StoreError> {
        let store = Self::open_bound_existing(
            conversation_id,
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        let mode: String = store
            .lock()?
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if mode != "wal" {
            return Err(super::storage(
                "archive capture requires writer-established WAL storage",
            ));
        }
        Ok(store)
    }

    /// Exclude every writer to the Session file, including other processes.
    /// Contention fails immediately.
    pub fn archive_barrier(&self) -> io::Result<()> {
        let conn = self.lock().map_err(error)?;
        conn.busy_timeout(std::time::Duration::ZERO)
            .map_err(error)?;
        let acquired = conn.execute_batch("BEGIN IMMEDIATE").map_err(error);
        let restored = super::writer_busy_policy(&conn).map_err(error);
        acquired.and(restored)
    }

    pub fn archive_release(&self) -> io::Result<()> {
        self.lock()
            .map_err(error)?
            .execute_batch("ROLLBACK")
            .map_err(error)
    }

    pub fn archive_frontiers(
        &self,
    ) -> io::Result<(
        ConversationArchiveFrontiers,
        rustx_model::context::resources::ResourceReadCut,
    )> {
        let conn = self.lock().map_err(error)?;
        let max = |table: &str, key: &str| {
            conn.query_row(
                &format!("SELECT COALESCE(MAX({key}),0) FROM {table} WHERE {key} IS NOT NULL"),
                [],
                |r| r.get(0),
            )
            .map_err(error)
        };
        let projection_head =
            crate::sqlite::projection::current_checkpoint_id(&conn).map_err(error)?;
        let read_cut =
            super::compaction_resources::cut(&conn, &self.conversation_id).map_err(error)?;
        let messages = max("ledger_entries", "message_ordinal")?;
        Ok((
            ConversationArchiveFrontiers {
                journal: max("conversation_entries", "wire_sequence")?,
                messages,
                surface: messages,
                requests: conn.query_row(
                    "SELECT coalesce((SELECT wire_sequence FROM request_documents
                     WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND wire_sequence IS NOT NULL ORDER BY wire_sequence DESC LIMIT 1),0)",
                    [self.conversation_id.as_str()], |row| row.get(0),
                ).map_err(error)?,
                projections: max("checkpoint_heads", "activation")?,
                projection_head,
            },
            read_cut,
        ))
    }

    /// Fetch one immutable logical record; the database cursor/read snapshot is
    /// gone before the consumer sees it or waits on downstream backpressure.
    pub fn archive_record(
        &self,
        authority: Authority,
        after: i64,
        through: i64,
    ) -> io::Result<Option<(i64, String)>> {
        use rusqlite::OptionalExtension;
        if matches!(authority, Authority::Surface) {
            let connection = self.lock().map_err(error)?;
            let selected: Option<(i64, String, Option<String>)> = connection
                .query_row(
                    "SELECT message_ordinal, message_id, json_extract(record,'$.message.id')
                 FROM ledger_entries WHERE message_ordinal>?1 AND message_ordinal<=?2
                 ORDER BY message_ordinal LIMIT 1",
                    params![after, through],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(error)?;
            let after_revision = after.max(0);
            if after_revision < through
                && selected
                    .as_ref()
                    .is_none_or(|row| row.0 != after_revision + 1)
            {
                return Err(error("Surface archive has a missing revision"));
            }
            return selected
                .map(|(revision, message_id, ledger_message_id)| {
                    let operation = super::canonical::ledger::surface_append_operation(
                        message_id,
                        ledger_message_id.as_deref(),
                    )
                    .map_err(error)?;
                    Ok((revision, serde_json::to_string(&operation).map_err(error)?))
                })
                .transpose();
        }
        if matches!(authority, Authority::Requests) {
            let connection = self.lock().map_err(error)?;
            let selected: Option<(i64, Option<String>)> = connection.query_row(
                "SELECT wire_sequence,CASE WHEN octet_length(key)<=67108864 THEN key END FROM request_documents
                 WHERE kind='request' AND wire_sequence>?1 AND wire_sequence<=?2 ORDER BY wire_sequence LIMIT 1",
                params![after, through], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(error)?;
            return selected
                .map(|(ordinal, request)| {
                    let request = request
                        .ok_or_else(|| error("archived request identity exceeds byte bound"))?;
                    let snapshot = super::request::snapshot::load_request_snapshot(
                        &connection,
                        &self.conversation_id,
                        &rustx_identity::RequestId::new(request),
                    )
                    .map_err(error)?;
                    Ok((ordinal, serde_json::to_string(&snapshot).map_err(error)?))
                })
                .transpose();
        }
        if matches!(authority, Authority::Projections) {
            let connection = self.lock().map_err(error)?;
            let checkpoint = crate::sqlite::projection::timeline(
                &connection,
                rustx_model::context::checkpoint::ProjectionActivationId(
                    u64::try_from(after.max(0)).map_err(error)?,
                ),
                1,
            )
            .map_err(error)?
            .into_iter()
            .next();
            return checkpoint
                .filter(|checkpoint| {
                    checkpoint.activation.activation.0 <= u64::try_from(through).unwrap_or(0)
                })
                .map(|record| {
                    let activation = record.activation.activation.0;
                    let checkpoint = crate::sqlite::projection::activated(&connection, activation)
                        .map_err(error)?;
                    Ok((
                        i64::try_from(activation).map_err(error)?,
                        serde_json::to_string(&checkpoint).map_err(error)?,
                    ))
                })
                .transpose();
        }
        let (table, key, body) = authority.columns();
        self.lock().map_err(error)?.query_row(
            &format!("SELECT {key},{body} FROM {table} WHERE {key}>?1 AND {key}<=?2 ORDER BY {key} LIMIT 1"),
            params![after, through], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional().map_err(error)
    }
}

#[derive(Clone, Copy)]
pub enum Authority {
    Messages,
    Surface,
    Requests,
    Projections,
}
impl Authority {
    fn columns(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Messages => (
                "canonical_messages",
                "message_ordinal",
                "resolved_message_json",
            ),
            Self::Surface | Self::Requests | Self::Projections => {
                unreachable!("this authority requires its native logical record reader")
            }
        }
    }
}
