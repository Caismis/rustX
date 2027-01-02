//! Opening the Session database and selecting a conversation row.

use super::ConnectionSlot;
use crate::sqlite::statements::FixedStatements;
use rusqlite::OptionalExtension;
use std::sync::atomic::AtomicU64;
#[cfg(test)]
mod tests;

use crate::sqlite::auxiliary;
use rustx_events::types::RuntimeEvent;
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::RequestId;
use rustx_model::snapshot::ModelRequestOwner;

use super::{
    ConnectionOwner, Session, count_conversation_store_open, projection, seq_to_i64, storage,
    writer_busy_policy,
};
use crate::StoreError;
use rusqlite::{Connection, TransactionBehavior, params};
use rustx_identity::ConversationId;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(PartialEq, Eq)]
pub(super) struct Database {
    device: u64,
    inode: u64,
    created: Option<SystemTime>,
}

impl Database {
    pub(super) fn identify(path: &Path) -> Result<Self, StoreError> {
        // Closing a separate descriptor for the database would release POSIX
        // locks owned by SQLite. Read the file identity without opening it.
        let metadata = std::fs::metadata(path).map_err(|error| storage(error.to_string()))?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            created: metadata.created().ok(),
        })
    }
}

struct OpenHistory {
    file: Database,
    version: u64,
    store: crate::SessionReader,
}

fn data_version(store: &crate::SessionReader) -> Result<u64, StoreError> {
    version(&*store.lock()?, "PRAGMA main.data_version")
}

/// Retains one read-only SQLite connection for the viewer's current conversation.
#[derive(Clone, Default)]
pub struct HistoryReader(Arc<Mutex<Option<OpenHistory>>>);

impl HistoryReader {
    /// # Errors
    /// Returns an error when the selected conversation cannot be opened or checked.
    pub fn open(
        &self,
        conversation: &ConversationId,
        path: &Path,
    ) -> Result<crate::SessionReader, StoreError> {
        use nix::fcntl::{AT_FDCWD, AtFlags};
        use nix::unistd::{AccessFlags, faccessat};

        let file = Database::identify(path)?;
        let mut slot = self
            .0
            .lock()
            .map_err(|_| storage("history reader unavailable"))?;
        if let Some(current) = slot.as_ref()
            && current.store.conversation_id == *conversation
            && current.file == file
            && faccessat(AT_FDCWD, path, AccessFlags::R_OK, AtFlags::AT_EACCESS).is_ok()
            && data_version(&current.store)? == current.version
        {
            return Ok(current.store.clone());
        }
        *slot = None;
        let store = crate::SessionReader::open(conversation.clone(), path)?;
        *slot = Some(OpenHistory {
            file,
            version: data_version(&store)?,
            store: store.clone(),
        });
        Ok(store)
    }
}

pub fn register_integrity_function(connection: &Connection) -> Result<(), StoreError> {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    connection
        .create_scalar_function("rustx_inherited_context", 1, flags, |context| {
            let json = context.get::<String>(0)?;
            let error = |e: serde_json::Error| rusqlite::Error::UserFunctionError(e.into());
            let message = serde_json::from_str(&json).map_err(error)?;
            match crate::lineage_remap::reset_directory(&message) {
                Some(reset) => serde_json::to_string(&reset).map_err(error),
                None => Ok(json),
            }
        })
        .map_err(|e| storage(e.to_string()))?;
    connection
        .create_scalar_function("rustx_message_identity", 1, flags, |context| {
            let id = context
                .get_raw(0)
                .as_str()
                .map_err(|e| rusqlite::Error::UserFunctionError(e.into()))?;
            Ok(super::observation_membership::identity_str(id).to_vec())
        })
        .map_err(|e| storage(e.to_string()))?;
    // SQLite substr(TEXT) stops at NUL. Keep one character beyond the
    // longest preview scan so the reader can distinguish an exact fit.
    connection
        .create_scalar_function("rustx_turn_prefix", 1, flags, |context| {
            let text = context
                .get_raw(0)
                .as_str()
                .map_err(|e| rusqlite::Error::UserFunctionError(e.into()))?;
            Ok(text
                .chars()
                .take(crate::reading::TURN_RESPONSE_PREVIEW_MAX * 2 + 1)
                .collect::<String>())
        })
        .map_err(|e| storage(e.to_string()))?;
    connection
        .create_scalar_function("rustx_page_digest", 5, flags, |context| {
            let mut hash = blake3::Hasher::new();
            // Fixed-width scope, sequence and value length precede the key and payload.
            for index in 0..3 {
                hash.update(&context.get::<i64>(index)?.to_le_bytes());
            }
            hash.update(context.get_raw(3).as_str()?.as_bytes());
            hash.update(context.get_raw(4).as_blob()?);
            Ok(hash.finalize().as_bytes().to_vec())
        })
        .map_err(|e| storage(e.to_string()))?;
    connection
        .create_scalar_function("rustx_content_digest", 1, flags, |context| {
            use sha2::{Digest, Sha256};
            let bytes = context
                .get_raw(0)
                .as_str()
                .map_err(|e| rusqlite::Error::UserFunctionError(e.into()))?;
            Ok(format!("{:x}", Sha256::digest(bytes.as_bytes())))
        })
        .map_err(|e| storage(e.to_string()))
}

#[derive(Clone, Default)]
pub(super) struct ConversationScope(Arc<std::sync::RwLock<(String, i64)>>);

impl ConversationScope {
    pub(super) fn install(connection: &Connection) -> Result<Self, StoreError> {
        use rusqlite::functions::FunctionFlags;
        let scope = Self::default();
        let by_id = scope.clone();
        let by_row = scope.clone();
        let by_attempt = scope.clone();
        let flags = FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS;
        connection
            .create_scalar_function("rustx_conversation", 0, flags, move |_| {
                Ok(by_id.0.read().expect("conversation scope").0.clone())
            })
            .and_then(|()| {
                connection.create_scalar_function("rustx_conversation_row", 0, flags, move |_| {
                    Ok(by_row.0.read().expect("conversation scope").1)
                })
            })
            .and_then(|()| {
                use rusqlite::types::{Value, ValueRef};
                connection.create_scalar_function("rustx_attempt_key", 1, flags, move |context| {
                    let value = context.get_raw(0);
                    if value == ValueRef::Null {
                        return Ok(Value::Null);
                    }
                    let id = value.as_str()?;
                    let scope = by_attempt.0.read().expect("conversation scope");
                    let number = id
                        .strip_prefix(scope.0.as_str())
                        .and_then(|tail| tail.strip_prefix("-attempt-"))
                        .and_then(|tail| {
                            tail.parse::<i64>()
                                .ok()
                                .filter(|number| number.to_string() == tail)
                        });
                    Ok(number.map_or_else(|| Value::Text(id.to_owned()), Value::Integer))
                })
            })
            .map_err(|error| storage(format!("register conversation scope: {error}")))?;
        Ok(scope)
    }

    pub(super) fn bind(&self, conversation: &ConversationId, row: i64) {
        *self.0.write().expect("conversation scope") = (conversation.to_string(), row);
    }
}

pub(super) fn version(connection: &Connection, sql: &'static str) -> Result<u64, StoreError> {
    connection
        .query_row_cached(sql, [], |row| row.get(0))
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

pub fn configure_connection(
    connection: &mut Connection,
    in_memory: bool,
) -> Result<(), StoreError> {
    configure_settings(connection)?;
    if !in_memory {
        enable_wal(connection)?;
    }
    Ok(())
}

fn configure_settings(connection: &Connection) -> Result<(), StoreError> {
    register_integrity_function(connection)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL; PRAGMA page_size = 512; PRAGMA cache_size = -2000; PRAGMA wal_autocheckpoint = 7825;",
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("configure SQLite: {error}"))
        })?;
    writer_busy_policy(connection)
        .map_err(|error| storage(format!("configure SQLite busy policy: {error}")))?;
    Ok(())
}

pub(super) fn enable_wal(connection: &Connection) -> Result<(), StoreError> {
    let mode: String = connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("configure SQLite journal: {error}"))
        })?;
    if mode != "wal" {
        return Err(storage(format!("SQLite refused WAL journal mode: {mode}")));
    }
    Ok(())
}

pub(super) fn conversation_row(
    connection: &Connection,
    conversation_id: &ConversationId,
    include_retired: bool,
) -> Result<(i64, bool), StoreError> {
    connection
        .query_row_cached(
            "SELECT id,parent_id IS NOT NULL FROM conversations WHERE key=?1 AND (retired_at IS NULL OR ?2) AND json_type(record,'$.event_seq')='integer'",
            params![conversation_id.as_str(), include_retired],
            |row| Ok((row.get(0)?,row.get(1)?)),
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => StoreError::InvalidReference(
                format!("Conversation {conversation_id} is absent from the Session store"),
            ),
            error => super::sqlite_error(&error, format!("read conversation {conversation_id}: {error}")),
        })
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn has_table(connection: &Connection, table: &str) -> Result<bool, StoreError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("probe table {table}: {error}"))
        })
}

#[derive(Clone, Copy)]
pub enum PrimaryRequestFactKind {
    Started,
    Completed,
    Failed,
}

pub fn validate_primary_request_owner_event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    let (request_id, identity, kind) = match &event.event {
        RuntimeEvent::ModelRequestStarted {
            owner: ModelRequestOwner::Agent { identity },
            request_id,
            ..
        } => (request_id, identity, PrimaryRequestFactKind::Started),
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Agent { identity },
            request_id,
            ..
        } => (request_id, identity, PrimaryRequestFactKind::Completed),
        RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Agent { identity },
            request_id,
            ..
        } => (request_id, identity, PrimaryRequestFactKind::Failed),
        _ => {
            return Err(StoreError::InvalidReference(
                "AgentRequest scope selected a fact without primary Agent ownership".into(),
            ));
        }
    };
    validate_primary_request_owner_fact(connection, request_id, identity, event.sequence, kind)
}

pub fn validate_primary_request_owner_fact(
    connection: &Connection,
    request_id: &RequestId,
    identity: &rustx_model::snapshot::RequestIdentity,
    sequence: u64,
    kind: PrimaryRequestFactKind,
) -> Result<(), StoreError> {
    use super::request::{document, snapshot};

    let valid = if let Some(start) = document::wire_sequence(connection, request_id)? {
        let owner = ModelRequestOwner::Agent {
            identity: identity.clone(),
        };
        let start_matches = snapshot::find_request_start_event(connection, request_id)?
            .is_some_and(|event| {
                event.sequence == start && event.event.model_request_owner() == Some(&owner)
            });
        start_matches
            && match kind {
                PrimaryRequestFactKind::Started => start == sequence,
                PrimaryRequestFactKind::Completed | PrimaryRequestFactKind::Failed => {
                    start < sequence
                        && snapshot::find_request_outcome_event(connection, request_id)?
                            .is_some_and(|event| {
                                event.sequence == sequence
                                    && event.event.model_request_owner() == Some(&owner)
                                    && matches!(
                                        (kind, event.event),
                                        (
                                            PrimaryRequestFactKind::Completed,
                                            RuntimeEvent::ModelRequestCompleted { .. }
                                        ) | (
                                            PrimaryRequestFactKind::Failed,
                                            RuntimeEvent::ModelRequestFailed { .. }
                                        )
                                    )
                            })
                }
            }
    } else {
        false
    };
    if request_id != &identity.request_id() || !valid {
        return Err(StoreError::InvalidReference(format!(
            "Agent request {request_id} fact disagrees with its frozen request and journal"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
/// The actual bounded SQL used by the reader and its query-plan contract tests.
pub fn presentation_statements(
    query: &crate::presentation::FactQuery,
) -> Result<Vec<(String, Vec<rusqlite::types::Value>)>, StoreError> {
    use crate::presentation::FactScope;
    use rusqlite::types::Value;
    if query.limit == 0 || query.limit > 129 || query.kinds.is_empty() || query.kinds.len() > 32 {
        return Err(storage("invalid presentation fact query bound"));
    }
    let mut values = vec![
        Value::Integer(seq_to_i64(query.through)?),
        Value::Integer(seq_to_i64(
            query.before.unwrap_or(query.through.saturating_add(1)),
        )?),
    ];
    let scope = match &query.scope {
        FactScope::All => String::new(),
        FactScope::AgentRequest => " AND event_owner_kind = 'agent'".to_owned(),
        FactScope::ContextReading => format!(" AND {}", super::observation_occupancy::PREDICATE),
        FactScope::Compaction(operation) => {
            values.push(Value::Text(operation.to_string()));
            format!(" AND event_operation_id = ?{}", values.len())
        }
        FactScope::Step(attempt, turn) => {
            values.push(Value::Text(attempt.to_string()));
            values.push(Value::Text(turn.to_string()));
            concat!(
                " AND attempt_key = ",
                crate::sqlite::event_owner_key::attempt_parameter!("?3"),
                " AND turn_key = (",
                crate::sqlite::event_owner_key::turn!("?4"),
                ")"
            )
            .to_owned()
        }
        FactScope::Attempt(attempt) => {
            values.push(Value::Text(attempt.to_string()));
            concat!(
                " AND attempt_key = ",
                crate::sqlite::event_owner_key::attempt_parameter!("?3")
            )
            .to_owned()
        }
        FactScope::ToolCall {
            call_id,
            attempt,
            turn,
        } => {
            values.push(Value::Text(call_id.clone()));
            values.push(
                attempt
                    .as_ref()
                    .map_or(Value::Null, |id| Value::Text(id.to_string())),
            );
            values.push(
                turn.as_ref()
                    .map_or(Value::Null, |id| Value::Text(id.to_string())),
            );
            concat!(
                " AND event_tool_call_id = ?3 AND attempt_key IS ",
                crate::sqlite::event_owner_key::attempt_parameter!("?4"),
                " AND turn_key IS (",
                crate::sqlite::event_owner_key::turn!("?5"),
                ")"
            )
            .to_owned()
        }
        other => {
            let (field, value) = match other {
                FactScope::Request(value) => ("event_request_id", value),
                FactScope::Compaction(_) => unreachable!("compaction scope is handled separately"),
                FactScope::Execution(value) => ("event_execution_id", value),
                FactScope::Subagent(value) => ("event_subagent_id", value),
                FactScope::Workflow(value) => ("event_run_id", value),
                FactScope::Interaction(value) => ("event_interaction_id", value),
                FactScope::Message(value) => ("event_message_id", value),
                FactScope::All
                | FactScope::AgentRequest
                | FactScope::ContextReading
                | FactScope::Step(..)
                | FactScope::Attempt(..)
                | FactScope::ToolCall { .. } => unreachable!(),
            };
            values.push(Value::Text(value.clone()));
            format!(" AND {field} = ?3")
        }
    };
    let index = match query.scope {
        FactScope::All => "entries_journal_kind_idx",
        FactScope::AgentRequest => "entries_journal_primary_request_kind_idx",
        FactScope::ContextReading => "entries_journal_context_reading_idx",
        FactScope::Message(..) => "entries_journal_message_id_kind_idx",
        FactScope::Attempt(..) => "entries_journal_attempt_kind_idx",
        FactScope::Step(..) => "entries_journal_step_kind_idx",
        FactScope::Request(..) => "entries_journal_request_id_kind_idx",
        FactScope::Compaction(..) => "entries_journal_compaction_operation_kind_idx",
        FactScope::ToolCall { .. } => "entries_journal_tool_call_scope_kind_idx",
        FactScope::Execution(..) => "entries_journal_execution_id_kind_idx",
        FactScope::Subagent(..) => "entries_journal_subagent_id_kind_idx",
        FactScope::Workflow(..) => "entries_journal_run_id_kind_idx",
        FactScope::Interaction(..) => "entries_journal_interaction_id_kind_idx",
    };
    // Index selection is part of the bounded read contract, independent of
    // SQLite statistics and unrelated kind cardinalities.
    let encoded = matches!(
        query.scope,
        FactScope::All | FactScope::Attempt(..) | FactScope::Step(..) | FactScope::ToolCall { .. }
    );
    let kind_column = if encoded {
        "event_kind_key"
    } else {
        "event_kind"
    };
    let mut statements = Vec::new();
    for kind in &query.kinds {
        let mut params = values.clone();
        params.push(if encoded {
            super::event_kind_key::parameter(kind)
        } else {
            Value::Text((*kind).to_owned())
        });
        let kind_param = params.len();
        params.push(Value::Integer(seq_to_i64(query.after)?));
        let after_param = params.len();
        params.push(Value::Integer(
            i64::try_from(query.limit).map_err(|_| storage("fact limit"))?,
        ));
        let direction = if query.ascending { "ASC" } else { "DESC" };
        let columns = if matches!(query.scope, FactScope::All) {
            "wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,event_json"
        } else {
            "event_json"
        };
        let sql = format!("SELECT {columns} FROM entries INDEXED BY {index} WHERE conversation_id=rustx_conversation_row() AND wire_sequence <= ?1 AND wire_sequence < ?2{scope}
                AND {kind_column} = ?{kind_param} AND wire_sequence > ?{after_param}
                ORDER BY wire_sequence {direction} LIMIT ?{}", params.len());
        statements.push((sql, params));
    }
    Ok(statements)
}

pub const PRESENTATION_INDEXES: &[(&str, &str)] = &[
    (
        "entries_journal_primary_request_kind_idx",
        "(event_kind) WHERE event_owner_kind = 'agent'",
    ),
    (
        "entries_journal_message_id_kind_idx",
        "(event_message_id, event_kind) WHERE event_message_id IS NOT NULL",
    ),
    (
        "entries_journal_kind_idx",
        "(event_kind_key) WHERE wire_sequence IS NOT NULL",
    ),
    (
        "entries_journal_attempt_kind_idx",
        "(attempt_key, event_kind_key) WHERE wire_sequence IS NOT NULL",
    ),
    (
        "entries_journal_step_kind_idx",
        "(attempt_key, turn_key, event_kind_key) WHERE attempt_key IS NOT NULL AND turn_key IS NOT NULL",
    ),
    (
        "entries_journal_compaction_operation_kind_idx",
        "(event_operation_id, event_kind) WHERE event_operation_id IS NOT NULL",
    ),
    (
        "entries_journal_compaction_generation_idx",
        "(json_extract(event_json,'$.event.status.admission_generation')) WHERE event_kind='compaction_operation_updated'",
    ),
    (
        "entries_journal_auxiliary_compaction_kind_idx",
        "(json_extract(event_json, '$.event.business_source.operation_id'), event_kind) WHERE json_extract(event_json, '$.event.business_source.operation_id') IS NOT NULL",
    ),
    (
        "entries_journal_request_id_kind_idx",
        "(event_request_id, event_kind) WHERE event_request_id IS NOT NULL",
    ),
    (
        "entries_journal_programmatic_control_idx",
        "(observation_tool_ledger,observation_tool_block) WHERE event_kind='tool_execution_settlement_control_failed' AND observation_tool_ledger IS NOT NULL",
    ),
    (
        "entries_journal_programmatic_parent_idx",
        "(json_extract(event_json,'$.event.invocation_id.parent.assistant_message_id'),json_extract(event_json,'$.event.invocation_id.parent.block_index')) WHERE event_kind='native_tool_invocation' AND json_extract(event_json,'$.event.invocation_id.caller')='programmatic'",
    ),
    (
        "entries_journal_tool_call_scope_kind_idx",
        "(event_tool_call_id, attempt_key, turn_key, event_kind_key) WHERE event_tool_call_id IS NOT NULL",
    ),
    (
        "entries_journal_execution_id_kind_idx",
        "(event_execution_id, event_kind) WHERE event_execution_id IS NOT NULL",
    ),
    (
        "entries_journal_subagent_id_kind_idx",
        "(event_subagent_id, event_kind) WHERE event_subagent_id IS NOT NULL",
    ),
    (
        "entries_journal_run_id_kind_idx",
        "(event_run_id, event_kind) WHERE event_run_id IS NOT NULL",
    ),
    (
        "entries_journal_workflow_coordinates_idx",
        "(json_extract(event_json,'$.event.run_id.conversation_id'),json_extract(event_json,'$.event.run_id.origin.type'),coalesce(json_extract(event_json,'$.event.run_id.origin.attempt_id'),json_extract(event_json,'$.event.run_id.origin.start_id')),json_extract(event_json,'$.event.run_id.invocation')) WHERE event_kind='workflow_started'",
    ),
    (
        "entries_journal_workflow_node_run_kind_idx",
        "(event_instance_run, event_kind) WHERE event_instance_run IS NOT NULL",
    ),
    (
        "entries_journal_workflow_node_instance_kind_idx",
        "(event_instance, event_kind) WHERE event_instance IS NOT NULL",
    ),
    (
        "entries_journal_workflow_agent_node_idx",
        "(event_workflow_agent_node, event_kind) WHERE event_workflow_agent_node IS NOT NULL",
    ),
    (
        "entries_journal_interaction_id_kind_idx",
        "(event_interaction_id, event_kind) WHERE event_interaction_id IS NOT NULL",
    ),
];

const SESSION_FORMAT: i32 = 5;

fn require_current_format(connection: &Connection) -> Result<(), StoreError> {
    let version: i32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| super::sqlite_error(&error, "read Session store format"))?;
    if version != SESSION_FORMAT {
        return Err(unsupported_format(version));
    }
    Ok(())
}

pub(super) fn open_session_file(
    path: &Path,
    flags: rusqlite::OpenFlags,
    deadline: Option<Instant>,
) -> Result<Connection, StoreError> {
    use rusqlite::OpenFlags;
    let creating = flags.contains(OpenFlags::SQLITE_OPEN_CREATE);
    let fresh = match std::fs::metadata(path) {
        Ok(metadata) => creating && metadata.len() == 0,
        Err(error) if creating && error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => return Err(storage(format!("inspect {}: {error}", path.display()))),
    };
    if !fresh {
        // Even a read-only WAL query can create sidecars. Inspect the main
        // file through SQLite itself so closing the probe preserves POSIX locks.
        let absolute = std::path::absolute(path).map_err(|e| storage(e.to_string()))?;
        let mut uri =
            url::Url::from_file_path(absolute).map_err(|()| storage("invalid Session path"))?;
        uri.set_query(Some("immutable=1"));
        let probe = Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|error| super::sqlite_error(&error, "inspect Session store format"))?;
        #[cfg(test)]
        if super::query_work::WriterTrace::current().is_some() {
            super::query_work::install_trace(&probe);
        }
        require_current_format(&probe)?;
    }
    let connection = Connection::open_with_flags(path, flags).map_err(|error| {
        super::sqlite_error(&error, format!("open {}: {error}", path.display()))
    })?;
    #[cfg(test)]
    if super::query_work::WriterTrace::current().is_some() {
        super::query_work::install_trace(&connection);
    }
    connection
        .set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .map_err(|error| storage(format!("protect rejected SQLite: {error}")))?;
    if let Some(until) = deadline {
        let wait = until
            .saturating_duration_since(Instant::now())
            .saturating_add(Duration::from_millis(1))
            .min(Duration::from_millis(super::BUSY_TIMEOUT_MS));
        connection
            .busy_timeout(wait)
            .map_err(|error| storage(format!("bound physical reader wait: {error}")))?;
        connection
            .progress_handler(128, Some(move || Instant::now() >= until))
            .map_err(|error| storage(format!("bound physical reader work: {error}")))?;
    }
    // An uncheckpointed page one can override the main-file version.
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if std::fs::metadata(wal).is_ok_and(|file| file.len() > 32) {
        require_current_format(&connection)?;
    }
    Ok(connection)
}

pub(super) fn open_readonly_wal_connection(
    path: &Path,
    deadline: Option<Instant>,
) -> Result<Connection, StoreError> {
    let connection = open_session_file(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, deadline)?;
    #[cfg(any(test, feature = "test-hooks"))]
    super::commit_counter::install(&connection, path);
    #[cfg(feature = "issue-387-profile")]
    super::session_profile::observe(&connection);
    if deadline.is_none() {
        writer_busy_policy(&connection)
            .map_err(|error| storage(format!("configure SQLite busy policy: {error}")))?;
    }
    let mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read journal mode: {error}"))
        })?;
    if mode != "wal" {
        return Err(storage("read-only access requires WAL storage"));
    }
    register_integrity_function(&connection)?;
    Ok(connection)
}

pub(super) fn from_bound_connection(
    conversation_id: ConversationId,
    connection: Connection,
    row: (i64, bool),
) -> Result<Session, StoreError> {
    Session::from_bound_connection(conversation_id, connection, row)
}

fn check_schema_creation(connection: &Connection) -> Result<bool, StoreError> {
    // Read both facts from one SQLite snapshot, even if another opener is
    // concurrently creating the store. Only a blank database may be stamped.
    let (version, fresh): (i32, bool) = connection
        .query_row(
            "SELECT user_version, user_version=0 AND NOT EXISTS(SELECT 1 FROM sqlite_schema) FROM pragma_user_version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| super::sqlite_error(&error, "read Session store format"))?;
    if version == SESSION_FORMAT || fresh {
        return Ok(fresh);
    }
    Err(unsupported_format(version))
}

fn unsupported_format(version: i32) -> StoreError {
    StoreError::UnsupportedFormat(format!(
        "Unsupported Session store format {version} (expected {SESSION_FORMAT}). Open this Session with its original rustX build or start a new Session."
    ))
}

#[allow(clippy::too_many_lines)]
pub fn create_schema(connection: &mut Connection) -> Result<(), StoreError> {
    register_integrity_function(connection)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("create schema transaction: {error}"))
        })?;
    let connection = &transaction;
    if check_schema_creation(connection)? {
        connection
            .pragma_update(None, "user_version", SESSION_FORMAT)
            .map_err(|error| super::sqlite_error(&error, "write Session store format"))?;
    }
    connection
        .execute_batch(crate::records::sql::SCHEMA)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("create generic records: {error}"))
        })?;
    connection
        .execute_batch(crate::records::sql::journal::INDEXES)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    connection
        .execute_batch(super::observation_occupancy::INDEX)
        .map_err(|error| crate::sqlite::sqlite_error(&error, "create context reading index"))?;
    auxiliary::create_schema(connection)?;
    connection
        .execute_batch(&projection::completion_index_sql())
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    for (name, definition) in PRESENTATION_INDEXES {
        let (keys, predicate) = definition.split_once(" WHERE ").unwrap_or((definition, ""));
        let keys = keys
            .strip_prefix('(')
            .and_then(|keys| keys.strip_suffix(')'))
            .expect("index key list");
        let predicate = if predicate.is_empty() {
            String::new()
        } else {
            format!(" WHERE {predicate}")
        };
        connection
            .execute_batch(&format!(
                "CREATE INDEX IF NOT EXISTS {name} ON entries(conversation_id, {keys}, wire_sequence){predicate};"
            ))
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("create presentation index: {error}"))
            })?;
    }
    transaction.commit().map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("create schema commit: {error}"))
    })
}

macro_rules! initial_record {
    () => {
        "json_object('inbound_seq',0,'event_seq',0,'transcript',0,
        'transcript_count',0,'pending_count',0,'mutation',0,'step_seq',0,
        'surface_revision',0,'initialized',0)"
    };
}

macro_rules! fork_record {
    ($observed:literal, $journal:literal) => {
        concat!(
            "json_set(",
            initial_record!(),
            ",'$.initialized',1,'$.seed',json(:seed),'$.surface_revision',:ledger,
              '$.parent_position',:position,'$.parent_ledger',:ledger,
              '$.parent_observed_through',",
            $observed,
            ",'$.parent_journal',",
            $journal,
            ",'$.parent_projection',:projection)"
        )
    };
}

pub(super) fn unchanged_fork(
    connection: &Connection,
    position: u64,
    ledger: u64,
    projection: u64,
) -> Result<bool, StoreError> {
    connection.query_row_cached(
        concat!(
            "SELECT EXISTS(SELECT 1 FROM conversations c
             WHERE c.id=rustx_conversation_row() AND c.parent_through=:position AND c.record=",
            fork_record!("c.record->>'$.parent_observed_through'", "c.record->>'$.parent_journal'"),
            " AND NOT EXISTS(SELECT 1 FROM entries e WHERE e.conversation_id=c.id)
              AND NOT EXISTS(SELECT 1 FROM documents d WHERE d.scope=c.id))"
        ),
        rusqlite::named_params! {
            ":position": position, ":ledger": ledger, ":projection": projection, ":seed": super::canonical::EMPTY_SEED
        },
        |row| row.get(0),
    ).map_err(|error| super::sqlite_error(&error, "check unchanged fork"))
}

pub fn bind_identity(
    connection: &mut Connection,
    conversation_id: &ConversationId,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("bind conversation transaction: {error}"))
        })?;
    transaction
        .execute(
            concat!(
                "INSERT INTO conversations(key,record) VALUES(?1,",
                initial_record!(),
                ") ON CONFLICT(key) DO NOTHING"
            ),
            [conversation_id.as_str()],
        )
        .map_err(|error| {
            super::sqlite_error(&error, format!("bind conversation record: {error}"))
        })?;
    conversation_row(&transaction, conversation_id, false)?;
    transaction.commit().map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("bind conversation commit: {error}"))
    })?;
    Ok(())
}

pub(super) fn bind_child(
    transaction: &rusqlite::Transaction<'_>,
    child: &ConversationId,
    agent: &rustx_identity::AgentId,
    activation: &rustx_identity::SubagentId,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), StoreError> {
    let changed = transaction
        .execute_cached(
            concat!(
                "INSERT INTO conversations(key,owner_conversation_id,record)
            VALUES(?1,rustx_conversation_row(),json_set(",
                initial_record!(),
                ",'$.owner_agent',?2,'$.activation',?3,'$.expires',?4,'$.step_base',0))
            ON CONFLICT(key) DO UPDATE SET
                owner_conversation_id=excluded.owner_conversation_id,
                record=json_set(json_remove(conversations.record,'$.tools'),'$.owner_agent',?2,'$.activation',?3,
                    '$.expires',?4,'$.step_base',conversations.record->>'$.step_seq')
            WHERE conversations.retired_at IS NULL
                AND conversations.id!=excluded.owner_conversation_id
                AND (conversations.owner_conversation_id IS NULL
                    OR (conversations.owner_conversation_id=excluded.owner_conversation_id
                        AND conversations.record->>'$.owner_agent'=?2))"
            ),
            rusqlite::params![child.as_str(), agent.as_str(), activation.as_str(), expires_at.timestamp_millis()],
        )
        .map_err(|error| {
            super::sqlite_error(&error, format!("bind child Conversation: {error}"))
        })?;
    if changed != 1 {
        return Err(StoreError::InvalidReference(
            "child Conversation is retired or has a different owner".into(),
        ));
    }
    Ok(())
}

impl Session {
    #[must_use]
    pub fn with_lifecycle(mut self, guard: Arc<dyn crate::sqlite::OwnershipLock>) -> Self {
        self.lifecycle = Some(guard);
        self
    }
    pub fn close_storage_writer(&mut self) -> Result<(), StoreError> {
        let owner = Arc::get_mut(&mut self.reader.conn)
            .ok_or_else(|| storage("storage writer has outstanding connection owners"))?;
        let slot = owner
            .available
            .get_mut()
            .map_err(|_| storage("storage connection mutex poisoned"))?;
        let connection = slot
            .connection
            .take()
            .ok_or_else(|| storage("storage writer has an outstanding lease"))?;
        if let Err((connection, error)) = connection.close() {
            slot.connection = Some(connection);
            return Err(storage(format!("close storage writer: {error}")));
        }
        Ok(())
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn create_fork(
        path: &Path,
        conversation: &ConversationId,
        parent: &crate::reading::LineageReadCut,
        retained: u64,
    ) -> Result<(), StoreError> {
        Self::insert_branch(
            path,
            conversation,
            &parent.conversation_id,
            BranchPrefix {
                retained,
                through: parent.read_cut.through,
                journal: parent.read_cut.journal,
                projection: parent.projections.activation(),
            },
            super::tree::BranchCommit::Fixture(None),
        )?;
        Ok(())
    }

    pub fn commit_branch(
        path: &Path,
        conversation: &ConversationId,
        parent: &crate::reading::BranchAnchor,
        branch: super::tree::BranchCommit,
    ) -> Result<Option<crate::AcceptedInbound>, StoreError> {
        Self::insert_branch(
            path,
            conversation,
            &parent.conversation_id,
            BranchPrefix {
                retained: parent.retained,
                through: parent.through,
                journal: parent.journal,
                projection: parent.projection,
            },
            branch,
        )
    }
}

#[derive(Clone, Copy)]
struct BranchPrefix {
    retained: u64,
    through: u64,
    journal: u64,
    projection: u64,
}

impl crate::SessionReader {
    pub fn branch_child(
        &self,
        operation: &str,
    ) -> Result<
        Option<(
            ConversationId,
            rustx_identity::MessageId,
            crate::inbound::InboundSequence,
        )>,
        StoreError,
    > {
        self.lock()?
            .query_row(
                "SELECT c.key,s.record->>'$.id',s.inbound_sequence
             FROM session_records d CROSS JOIN conversations c ON c.key=d.record->>'$'
             CROSS JOIN submissions s ON s.conversation_id=c.id
             WHERE d.kind='branch_operation' AND d.key=?1 AND c.retired_at IS NULL
               AND s.channel='inbound' AND s.inbound_sequence=1",
                [operation],
                |r| {
                    Ok((
                        ConversationId::new(r.get::<_, String>(0)?),
                        rustx_identity::MessageId::new(r.get::<_, String>(1)?),
                        crate::inbound::InboundSequence::new(r.get(2)?),
                    ))
                },
            )
            .optional()
            .map_err(|e| super::sqlite_error(&e, "find accepted branch"))
    }
}
impl Session {
    fn insert_branch(
        path: &Path,
        conversation: &ConversationId,
        parent: &ConversationId,
        prefix: BranchPrefix,
        branch: super::tree::BranchCommit,
    ) -> Result<Option<crate::AcceptedInbound>, StoreError> {
        let BranchPrefix {
            retained,
            through: observed_through,
            journal: observed_journal,
            projection: observed_projection,
        } = prefix;
        let source = Self::open_bound_existing(
            parent.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        let mut child = source.clone();
        let conversation = conversation.clone();
        let writer = source
            .writer
            .as_ref()
            .ok_or_else(|| storage("missing Session writer"))?;
        let receipt = writer.commit(&source, move |tx, scope| {
            use super::tree::BranchCommit;
            let (tree, input, operation) = match branch {
                BranchCommit::Publish { update, input } => (Some(update), input, None),
                BranchCommit::Reserve(key) => (None, None, Some(key)),
                #[cfg(any(test, feature = "test-hooks"))]
                BranchCommit::Fixture(input) => (None, input, None),
            };
            let operation = operation
                .as_deref()
                .or_else(|| input.as_ref()?.correlation.as_deref());
            // A hook may already have had external effects, even when the
            // private allocation was subsequently retired.
            if let Some(key) = operation {
                let reserved = tx
                    .execute(
                        "INSERT INTO session_records(kind,key,record)
                     VALUES('branch_operation',?1,json_quote(?2))
                     ON CONFLICT(kind,key) DO NOTHING",
                        params![key, conversation.as_str()],
                    )
                    .map_err(|e| super::sqlite_error(&e, "reserve branch operation"))?;
                if reserved == 0 {
                    return Err(StoreError::CorrelationConflict {
                        correlation: key.to_owned(),
                    });
                }
            }
            let parent_through = if retained == 0 {
                0
            } else {
                tx.query_row_cached(
                    "SELECT position FROM ledger_entries WHERE message_ordinal=?1 AND position<=?2",
                    params![retained, observed_through],
                    |row| row.get::<_, u64>(0),
                )
                .map_err(|error| super::sqlite_error(&error, "read tree fork point"))?
            };
            let inserted = tx
                .execute(
                    concat!(
                    "INSERT INTO conversations(key,parent_id,parent_through,record)
                     SELECT :conversation,id,:position,",
                    fork_record!(":observed", ":journal"),
                    " FROM conversations WHERE id=rustx_conversation_row() AND retired_at IS NULL"
                ),
                    rusqlite::named_params! {
                        ":conversation": conversation.as_str(),
                        ":position": parent_through,
                        ":seed": super::canonical::EMPTY_SEED,
                        ":ledger": retained,
                        ":observed": observed_through,
                        ":journal": observed_journal,
                        ":projection": observed_projection,
                    },
                )
                .map_err(|error| super::sqlite_error(&error, "create tree fork"))?;
            if inserted != 1 {
                return Err(storage("tree fork parent was retired"));
            }

            #[cfg(all(test, unix))]
            super::tests::branch_crash::checkpoint("child");
            let row = tx.last_insert_rowid();
            if let Some(tree) = tree {
                tree.persist(tx)?;
            }
            let Some(input) = input else {
                return Ok(Some(None));
            };
            // Coalesced batches run on the primary connection. Bind that actual
            // connection to the child for admission, then restore the source
            // before the writer processes a sibling batch, including on error.
            let (_, parent_row, forked) = child.scope.as_ref().expect("bound source");
            if !forked {
                super::forks::select_views(tx, true)?;
            }
            scope.bind(&conversation, row);
            let parent = std::mem::replace(&mut child.reader.conversation_id, conversation);
            let receipt = super::inbox::accept_inbound_tx(&child, tx, *input);
            scope.bind(&parent, *parent_row);
            if !forked {
                super::forks::select_views(tx, false)?;
            }
            receipt.map(|value| Some(Some(value)))
        })?;
        Ok(receipt.flatten())
    }

    pub fn retire_unowned_conversation(
        path: &Path,
        conversation: &ConversationId,
    ) -> Result<(), StoreError> {
        if !path.is_file() {
            return Ok(());
        }
        let store = match Self::open_bound_existing(
            conversation.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        ) {
            Ok(store) => store,
            Err(StoreError::InvalidReference(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        store.write_batch(|transaction| {
            transaction
                .execute(
                    "UPDATE conversations SET retired_at=unixepoch()
                     WHERE id=rustx_conversation_row() AND owner_conversation_id IS NULL AND retired_at IS NULL",
                    [],
                )
                .map_err(|error| super::sqlite_error(&error, format!("retire private Conversation: {error}")))?;
            Ok(())
        })
    }

    /// Retires the reserved Conversation of an abandoned child spawn. The
    /// child may have stopped before creating its durable row.
    ///
    /// # Errors
    /// Returns an error if the store cannot be opened or if a live row found
    /// during open cannot be retired by the Session writer.
    pub fn retire_abandoned_child_conversation(
        path: &Path,
        conversation: &ConversationId,
    ) -> Result<(), StoreError> {
        if !path
            .try_exists()
            .map_err(|error| storage(error.to_string()))?
        {
            return Ok(());
        }
        let store = match Self::open_bound_existing(
            conversation.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        ) {
            Ok(store) => store,
            Err(StoreError::InvalidReference(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let conversation = conversation.clone();
        store.write_batch(move |transaction| {
            let changed = transaction
                .execute(
                    "UPDATE conversations SET retired_at=unixepoch()
                     WHERE id=rustx_conversation_row() AND retired_at IS NULL",
                    [],
                )
                .map_err(|error| {
                    super::sqlite_error(&error, "retire abandoned child Conversation")
                })?;
            if changed != 1 {
                return Err(StoreError::InvalidReference(format!(
                    "failed to retire live child Conversation {conversation}"
                )));
            }
            Ok(())
        })
    }

    fn restore_checkpoint_on_close(&self) -> Result<(), StoreError> {
        self.lock()?
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                false,
            )
            .map_err(|error| storage(format!("restore SQLite checkpoint on close: {error}")))?;
        Ok(())
    }

    /// Opens a durable store at `path`, creating any missing schema objects.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite cannot open or initialize the database.
    pub fn open(conversation_id: ConversationId, path: &Path) -> Result<Self, StoreError> {
        Self::open_with_lease(conversation_id, path, || Ok(())).map(|(store, ())| store)
    }

    /// Admit the file format before creating the runtime writer lock.
    /// # Errors
    /// Refuses incompatible stores, unavailable leases and database failures.
    pub fn open_with_lease<L>(
        conversation_id: ConversationId,
        path: &Path,
        acquire: impl FnOnce() -> std::io::Result<L>,
    ) -> Result<(Self, L), StoreError> {
        count_conversation_store_open();
        #[cfg(any(test, feature = "test-hooks"))]
        rustx_transcript::static_effects::observe(rustx_transcript::static_effects::Effect::State);
        let mut connection = open_session_file(path, rusqlite::OpenFlags::default(), None)?;
        let lease = acquire().map_err(|error| storage(error.to_string()))?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::commit_counter::install(&connection, path);
        #[cfg(feature = "issue-387-profile")]
        super::session_profile::observe(&connection);
        configure_settings(&connection)?;
        // Commit the format to the main file before WAL readers can see the store.
        create_schema(&mut connection)?;
        enable_wal(&connection)?;
        bind_identity(&mut connection, &conversation_id)?;
        let mut store = Self::from_validated_connection(conversation_id, connection)?;
        store.restore_checkpoint_on_close()?;
        store.writer = Some(super::writer::SessionWriter::new(path));
        Ok((store, lease))
    }
    /// Opens an existing bound store for management without initializing state.
    ///
    /// # Errors
    /// Missing, unbound and wrong-identity stores are rejected.
    pub fn open_existing(conversation_id: ConversationId, path: &Path) -> Result<Self, StoreError> {
        Self::open_bound_existing(
            conversation_id,
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
    }
    /// Startup recovery is an explicit writer operation, never a management read.
    /// It may recover WAL or convert a compatible rollback journal, but cannot
    /// create, initialize, or migrate a store.
    pub fn recover_existing(
        conversation_id: ConversationId,
        path: &Path,
        lifecycle: Arc<dyn crate::sqlite::OwnershipLock>,
    ) -> Result<Self, StoreError> {
        let store = Self::open_bound_existing(
            conversation_id,
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        configure_connection(&mut *store.lock()?, false)?;
        Ok(store.with_lifecycle(lifecycle))
    }
    pub fn open_bound_existing(
        conversation_id: ConversationId,
        path: &Path,
        flags: rusqlite::OpenFlags,
    ) -> Result<Self, StoreError> {
        count_conversation_store_open();
        let connection = open_session_file(path, flags, None)?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::commit_counter::install(&connection, path);
        #[cfg(feature = "issue-387-profile")]
        super::session_profile::observe(&connection);
        let mode: String = connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("read journal mode: {error}"))
            })?;
        if mode != "wal"
            && !(mode == "delete" && flags.contains(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE))
        {
            return Err(storage("existing-only management requires WAL storage"));
        }
        writer_busy_policy(&connection)
            .map_err(|error| storage(format!("configure SQLite busy policy: {error}")))?;
        register_integrity_function(&connection)?;
        connection
            .execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("configure existing SQLite: {error}"))
            })?;
        let mut store = Self::from_validated_connection(conversation_id, connection)?;
        store.restore_checkpoint_on_close()?;
        if flags.contains(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) {
            store.writer = Some(super::writer::SessionWriter::new(path));
        }
        Ok(store)
    }
    /// Creates an in-memory store for tests and headless ephemeral runs.
    ///
    /// # Errors
    ///
    /// Returns an error if the in-memory `SQLite` connection cannot be
    /// configured or initialized.
    pub fn in_memory(conversation_id: ConversationId) -> Result<Self, StoreError> {
        count_conversation_store_open();
        let mut connection = Connection::open_in_memory()
            .map_err(|error| crate::sqlite::sqlite_error(&error, format!("in-memory: {error}")))?;
        configure_connection(&mut connection, true)?;
        Self::from_connection(conversation_id, connection)
    }
    pub fn from_connection(
        conversation_id: ConversationId,
        mut connection: Connection,
    ) -> Result<Self, StoreError> {
        create_schema(&mut connection)?;
        bind_identity(&mut connection, &conversation_id)?;
        Self::from_validated_connection(conversation_id, connection)
    }
    fn from_validated_connection(
        conversation_id: ConversationId,
        connection: Connection,
    ) -> Result<Self, StoreError> {
        let row = conversation_row(&connection, &conversation_id, false)?;
        Self::from_bound_connection(conversation_id, connection, row)
    }

    fn from_bound_connection(
        conversation_id: ConversationId,
        connection: Connection,
        (row, forked): (i64, bool),
    ) -> Result<Self, StoreError> {
        let (scope, fork) = bind(&conversation_id, &connection, row, forked)?;
        let lease_generation = Arc::new(AtomicU64::new(0));
        let revised = Arc::new(AtomicU64::new(0));
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| super::sqlite_error(&error, "read mutation dependencies"))?;
        let columns = super::mutations::Columns::read(&transaction)?;
        transaction
            .commit()
            .map_err(|error| super::sqlite_error(&error, "finish reading mutation dependencies"))?;
        columns.install(&connection, lease_generation.clone(), revised.clone())?;
        let mut store = Self::from_connection_owner(
            conversation_id,
            owner(connection, fork, lease_generation, revised),
        );
        store.scope = Some((scope, row, store.conn.fork.is_some()));
        Ok(store)
    }
}
impl crate::SessionReader {
    pub(super) fn open_fork_parent(
        conversation_id: ConversationId,
        database: &Path,
    ) -> Result<Self, StoreError> {
        let connection =
            open_session_file(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, None)?;
        register_integrity_function(&connection)?;
        let row = conversation_row(&connection, &conversation_id, true)?;
        Self::from_bound_connection(conversation_id, connection, row)
    }

    /// Open one existing conversation without acquiring mutation or recovery authority.
    pub fn open(conversation_id: ConversationId, path: &Path) -> Result<Self, StoreError> {
        count_conversation_store_open();
        let connection = open_readonly_wal_connection(path, None)?;
        let row = conversation_row(&connection, &conversation_id, false)?;
        Self::from_bound_connection(conversation_id, connection, row)
    }
    fn from_bound_connection(
        conversation_id: ConversationId,
        connection: Connection,
        (row, forked): (i64, bool),
    ) -> Result<Self, StoreError> {
        let (_, fork) = bind(&conversation_id, &connection, row, forked)?;
        Ok(Self::from_connection_owner(
            conversation_id,
            owner(connection, fork, Arc::default(), Arc::default()),
        ))
    }
}
fn bind(
    conversation_id: &ConversationId,
    connection: &Connection,
    row: i64,
    forked: bool,
) -> Result<(ConversationScope, Option<i64>), StoreError> {
    let scope = ConversationScope::install(connection)?;
    scope.bind(conversation_id, row);
    if forked {
        super::forks::select_views(connection, true)?;
    }
    connection.set_prepared_statement_cache_capacity(256);
    // Native readers select bounded index ranges explicitly. Do not
    // recompile their plans whenever a historical cut or identity changes:
    // bundled SQLite's STAT4 parameter-sensitive planning otherwise does
    // so even for reused statements. Schema changes still invalidate plans.
    connection
        .set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
            true,
        )
        .map_err(|error| storage(format!("configure stable SQLite plans: {error}")))?;
    Ok((scope, forked.then_some(row)))
}
fn owner(
    connection: Connection,
    fork: Option<i64>,
    lease_generation: Arc<AtomicU64>,
    revised: Arc<AtomicU64>,
) -> Arc<ConnectionOwner> {
    Arc::new(ConnectionOwner {
        view: super::mounted::Followers::default(),
        messages: std::sync::OnceLock::new(),
        held_publication: Mutex::default(),
        hook_clock: crate::sqlite::hooks::HookClock::default(),
        available: Mutex::new(ConnectionSlot {
            connection: Some(connection),
            primary_input: None,
        }),
        bodies: Arc::default(),
        selected: Mutex::default(),
        revised,
        fork,
        request_read: Mutex::default(),
        wake: Condvar::new(),
        poisoned: AtomicBool::new(false),
        lease_generation,
        active_interrupt: Mutex::new(None),
    })
}
