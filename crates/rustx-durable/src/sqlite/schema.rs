//! Opening the Session database and selecting a conversation row.

use super::observation_response;
use super::{ConnectionSlot, event_insert};
use crate::sqlite::statements::FixedStatements;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
#[cfg(test)]
mod tests;

use crate::model::snapshot::ModelRequestOwner;
use crate::sqlite::auxiliary;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::runtime::identity::RequestId;

use super::{
    ConnectionOwner, SqliteConversationStore, append_validation, count_conversation_store_open,
    history_cache, projection, seq_to_i64, storage, writer_busy_policy,
};
use crate::ConversationStoreError;
use rusqlite::{Connection, TransactionBehavior, params};
use rustx_types::runtime::identity::ConversationId;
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
    pub(super) fn identify(path: &Path) -> Result<Self, ConversationStoreError> {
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

struct OpenTrace {
    file: Database,
    version: u64,
    store: SqliteConversationStore,
}

fn data_version(store: &SqliteConversationStore) -> Result<u64, ConversationStoreError> {
    version(&*store.lock()?, "PRAGMA main.data_version")
}

/// Retains one read-only SQLite connection for the viewer's current conversation.
#[derive(Clone, Default)]
pub struct TraceReader(Arc<Mutex<Option<OpenTrace>>>);

impl TraceReader {
    /// # Errors
    /// Returns an error when the selected conversation cannot be opened or checked.
    pub fn open(
        &self,
        conversation: &ConversationId,
        path: &Path,
    ) -> Result<SqliteConversationStore, ConversationStoreError> {
        use nix::fcntl::{AT_FDCWD, AtFlags};
        use nix::unistd::{AccessFlags, faccessat};

        let file = Database::identify(path)?;
        let mut slot = self
            .0
            .lock()
            .map_err(|_| storage("trace reader unavailable"))?;
        if let Some(current) = slot.as_ref()
            && current.store.conversation_id == *conversation
            && current.file == file
            && faccessat(AT_FDCWD, path, AccessFlags::R_OK, AtFlags::AT_EACCESS).is_ok()
            && data_version(&current.store)? == current.version
        {
            return Ok(current.store.clone());
        }
        *slot = None;
        let store = SqliteConversationStore::open_existing(conversation.clone(), path)?;
        *slot = Some(OpenTrace {
            file,
            version: data_version(&store)?,
            store: store.clone(),
        });
        Ok(store)
    }
}

pub fn register_integrity_function(connection: &Connection) -> Result<(), ConversationStoreError> {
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
    pub(super) fn install(connection: &Connection) -> Result<Self, ConversationStoreError> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SchemaVersions {
    pub main: u64,
    pub temp: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Versions {
    pub data: u64,
    pub schema: SchemaVersions,
}

pub(super) fn version(
    connection: &Connection,
    sql: &'static str,
) -> Result<u64, ConversationStoreError> {
    connection
        .query_row_cached(sql, [], |row| row.get(0))
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

impl SchemaVersions {
    pub(super) fn read(connection: &Connection) -> Result<Self, ConversationStoreError> {
        Ok(Self {
            main: version(connection, "PRAGMA main.schema_version")?,
            temp: version(connection, "PRAGMA temp.schema_version")?,
        })
    }
}

impl Versions {
    pub(super) fn read(connection: &Connection) -> Result<Self, ConversationStoreError> {
        Ok(Self {
            data: version(connection, "PRAGMA main.data_version")?,
            schema: SchemaVersions::read(connection)?,
        })
    }
}

pub fn configure_connection(
    connection: &mut Connection,
    in_memory: bool,
) -> Result<(), ConversationStoreError> {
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
    if !in_memory {
        let mode: String = connection
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("configure SQLite journal: {error}"))
            })?;
        if mode != "wal" {
            return Err(storage(format!("SQLite refused WAL journal mode: {mode}")));
        }
    }
    Ok(())
}

pub(super) fn conversation_row(
    connection: &Connection,
    conversation_id: &ConversationId,
    include_retired: bool,
) -> Result<i64, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT id FROM conversations WHERE key=?1 AND (retired_at IS NULL OR ?2) AND json_type(record,'$.event_seq')='integer'",
            params![conversation_id.as_str(), include_retired],
            |row| row.get(0),
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => ConversationStoreError::InvalidReference(
                format!("Conversation {conversation_id} is absent from the Session store"),
            ),
            error => super::sqlite_error(&error, format!("read conversation {conversation_id}: {error}")),
        })
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn has_table(connection: &Connection, table: &str) -> Result<bool, ConversationStoreError> {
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

pub const CONTEXT_READING_PREDICATE: &str = "event_kind = 'compaction_completed' OR (COALESCE(json_type(event_json, '$.event.usage.input_tokens'), 'null') != 'null' AND event_owner_kind = 'agent')";

#[derive(Clone, Copy)]
pub enum PrimaryRequestFactKind {
    Started,
    Completed,
    Failed,
}

pub fn validate_primary_request_owner_event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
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
            return Err(ConversationStoreError::InvalidReference(
                "AgentRequest scope selected a fact without primary Agent ownership".into(),
            ));
        }
    };
    validate_primary_request_owner_fact(connection, request_id, identity, event.sequence, kind)
}

pub fn validate_primary_request_owner_fact(
    connection: &Connection,
    request_id: &RequestId,
    identity: &crate::model::snapshot::RequestIdentity,
    sequence: u64,
    kind: PrimaryRequestFactKind,
) -> Result<(), ConversationStoreError> {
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
        return Err(ConversationStoreError::InvalidReference(format!(
            "Agent request {request_id} fact disagrees with its frozen request and journal"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
/// The actual bounded SQL used by the reader and its query-plan contract tests.
pub fn presentation_statements(
    query: &crate::presentation::FactQuery,
) -> Result<Vec<(String, Vec<rusqlite::types::Value>)>, ConversationStoreError> {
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
        FactScope::ContextReading => format!(" AND ({CONTEXT_READING_PREDICATE}) = 1"),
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
    let mut statements = Vec::new();
    for kind in &query.kinds {
        let mut params = values.clone();
        params.push(
            if matches!(
                query.scope,
                FactScope::All | FactScope::Attempt(..) | FactScope::ToolCall { .. }
            ) {
                super::event_kind_key::parameter(kind)
            } else {
                Value::Text((*kind).to_owned())
            },
        );
        let kind_param = params.len();
        params.push(Value::Integer(seq_to_i64(query.after)?));
        let after_param = params.len();
        params.push(Value::Integer(
            i64::try_from(query.limit).map_err(|_| storage("fact limit"))?,
        ));
        let direction = if query.ascending { "ASC" } else { "DESC" };
        let kind_column = match query.scope {
            FactScope::All | FactScope::Attempt(..) | FactScope::ToolCall { .. } => {
                "event_kind_key"
            }
            _ => "event_kind",
        };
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
        "entries_journal_context_reading_idx",
        "(event_kind) WHERE (event_kind = 'compaction_completed' OR (COALESCE(json_type(event_json, '$.event.usage.input_tokens'), 'null') != 'null' AND event_owner_kind = 'agent')) = 1",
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
        "(attempt_key, turn_key, event_kind) WHERE attempt_key IS NOT NULL AND turn_key IS NOT NULL",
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

const SESSION_FORMAT: i32 = 4;

pub(super) fn open_readonly_wal_connection(
    path: &Path,
    deadline: Option<Instant>,
) -> Result<Connection, ConversationStoreError> {
    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("open read-only {}: {error}", path.display()),
            )
        })?;
    #[cfg(any(test, feature = "test-hooks"))]
    super::commit_counter::install(&connection, path);
    #[cfg(feature = "issue-387-profile")]
    super::session_profile::observe(&connection);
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
    } else {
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
    check_session_format(&connection, false)?;
    register_integrity_function(&connection)?;
    connection
        .execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("configure read-only SQLite: {error}"))
        })?;
    Ok(connection)
}

pub(super) fn from_bound_connection(
    conversation_id: ConversationId,
    connection: Connection,
    row: i64,
) -> Result<SqliteConversationStore, ConversationStoreError> {
    SqliteConversationStore::from_bound_connection(conversation_id, connection, row)
}

fn check_session_format(
    connection: &Connection,
    creating: bool,
) -> Result<bool, ConversationStoreError> {
    // Read both facts from one SQLite snapshot, even if another opener is
    // concurrently creating the store. Only a blank database may be stamped.
    let (version, fresh): (i32, bool) = connection
        .query_row(
            "SELECT user_version, user_version=0 AND NOT EXISTS(SELECT 1 FROM sqlite_schema) FROM pragma_user_version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| super::sqlite_error(&error, "read Session store format"))?;
    if version == SESSION_FORMAT || (creating && fresh) {
        return Ok(fresh);
    }
    Err(storage(format!(
        "Unsupported Session store format {version} (expected {SESSION_FORMAT}). Open this Session with its original rustX build or start a new Session."
    )))
}

#[allow(clippy::too_many_lines)]
pub fn create_schema(connection: &mut Connection) -> Result<(), ConversationStoreError> {
    register_integrity_function(connection)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("create schema transaction: {error}"))
        })?;
    let connection = &transaction;
    if check_session_format(connection, true)? {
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
        .execute_batch(
            "CREATE INDEX IF NOT EXISTS live_document_unsettled_idx ON document_revisions(scope,key) WHERE kind='live' AND seq=1 AND json_extract(content, '$.settlement') IS NULL;",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    connection
        .execute_batch(crate::records::sql::journal::INDEXES)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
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
        'initialized',0,'identity_through',0,'identity_count',0,'open_tools',0)"
    };
}

macro_rules! fork_record {
    ($observed:literal, $journal:literal) => {
        concat!(
            "json_set(",
            initial_record!(),
            ",'$.initialized',1,'$.seed',json(:seed),'$.surface_revision',:ledger,
              '$.surface_generation',0,'$.parent_position',:position,'$.parent_ledger',:ledger,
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
) -> Result<bool, ConversationStoreError> {
    connection.query_row_cached(
        concat!(
            "SELECT EXISTS(SELECT 1 FROM conversations c
             WHERE c.id=rustx_conversation_row() AND c.parent_through=:position AND c.record=",
            fork_record!("c.record->>'$.parent_observed_through'", "c.record->>'$.parent_journal'"),
            " AND NOT EXISTS(SELECT 1 FROM entries e WHERE e.conversation_id=c.id)
              AND NOT EXISTS(SELECT 1 FROM documents d WHERE d.owner_id=c.id AND d.scope_kind='conversation'))"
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
) -> Result<(), ConversationStoreError> {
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
    agent: &rustx_types::runtime::identity::AgentId,
    activation: &rustx_types::runtime::identity::SubagentId,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), ConversationStoreError> {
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
        return Err(ConversationStoreError::InvalidReference(
            "child Conversation is retired or has a different owner".into(),
        ));
    }
    Ok(())
}

impl SqliteConversationStore {
    #[must_use]
    pub fn with_lifecycle(mut self, guard: Arc<dyn crate::sqlite::OwnershipLock>) -> Self {
        self.lifecycle = Some(guard);
        self
    }
    pub fn close_storage_writer(&mut self) -> Result<(), ConversationStoreError> {
        let owner = Arc::get_mut(&mut self.conn)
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
            slot.returned(Some(connection));
            return Err(storage(format!("close storage writer: {error}")));
        }
        Ok(())
    }
    /// Create a tree fork in the parent's Session store. The row is ready for
    /// catalog publication once the writer commits the immutable parent cut.
    pub fn create_fork(
        path: &Path,
        conversation: &ConversationId,
        parent: &crate::reading::LineageReadCut,
        retained: u64,
    ) -> Result<(), ConversationStoreError> {
        let source = Self::open_bound_existing(
            parent.conversation_id.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        let observed_through = parent.read_cut.through;
        let observed_journal = parent.read_cut.journal;
        let observed_projection = parent.projections.activation();
        let conversation = conversation.clone();
        source.write_batch(move |tx| {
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
            let inserted = tx.execute(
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
            Ok(())
        })?;
        super::forks::remember_parent(path, parent, retained, observed_projection);
        Ok(())
    }

    pub fn retire_unowned_conversation(
        path: &Path,
        conversation: &ConversationId,
    ) -> Result<(), ConversationStoreError> {
        if !path.is_file() {
            return Ok(());
        }
        let store = match Self::open_bound_existing(
            conversation.clone(),
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        ) {
            Ok(store) => store,
            Err(ConversationStoreError::InvalidReference(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        store.write_batch_without_prefix(|transaction| {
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
    ) -> Result<(), ConversationStoreError> {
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
            Err(ConversationStoreError::InvalidReference(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let conversation = conversation.clone();
        store.write_batch_without_prefix(move |transaction| {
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
                return Err(ConversationStoreError::InvalidReference(format!(
                    "failed to retire live child Conversation {conversation}"
                )));
            }
            Ok(())
        })
    }

    fn restore_checkpoint_on_close(&self) -> Result<(), ConversationStoreError> {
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
    pub fn open(
        conversation_id: ConversationId,
        path: &Path,
    ) -> Result<Self, ConversationStoreError> {
        count_conversation_store_open();
        #[cfg(any(test, feature = "test-hooks"))]
        rustx_types::local_runtime::static_effects::observe(
            rustx_types::local_runtime::static_effects::Effect::State,
        );
        let mut connection = Connection::open(path).map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("open {}: {error}", path.display()))
        })?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::commit_counter::install(&connection, path);
        #[cfg(feature = "issue-387-profile")]
        super::session_profile::observe(&connection);
        connection
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .map_err(|error| storage(format!("protect rejected SQLite: {error}")))?;
        check_session_format(&connection, true)?;
        configure_connection(&mut connection, false)?;
        let mut store = Self::from_connection(conversation_id, connection)?;
        store.restore_checkpoint_on_close()?;
        store.session_writer = Some(super::writer::SessionWriter::new(path));
        Ok(store)
    }
    /// Opens an existing bound store for management without initializing state.
    ///
    /// # Errors
    /// Missing, unbound and wrong-identity stores are rejected.
    pub fn open_existing(
        conversation_id: ConversationId,
        path: &Path,
    ) -> Result<Self, ConversationStoreError> {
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
    ) -> Result<Self, ConversationStoreError> {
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
    ) -> Result<Self, ConversationStoreError> {
        use std::io::Read as _;
        count_conversation_store_open();
        // Reject unsupported file formats before SQLite access. WAL readers may
        // create/rebuild physical sidecars; that is not application-state repair.
        let mut header = [0; 20];
        std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut header))
            .map_err(|error| storage(format!("read existing database header: {error}")))?;
        if &header[..16] != b"SQLite format 3\0" || !matches!(&header[18..20], [1, 1] | [2, 2]) {
            return Err(storage(
                "existing-only access requires a supported SQLite file format",
            ));
        }
        let connection = Connection::open_with_flags(path, flags).map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("open existing {}: {error}", path.display()),
            )
        })?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::commit_counter::install(&connection, path);
        #[cfg(feature = "issue-387-profile")]
        super::session_profile::observe(&connection);
        connection
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .map_err(|error| storage(format!("protect rejected SQLite: {error}")))?;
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
            store.session_writer = Some(super::writer::SessionWriter::new(path));
        }
        Ok(store)
    }
    /// Creates an in-memory store for tests and headless ephemeral runs.
    ///
    /// # Errors
    ///
    /// Returns an error if the in-memory `SQLite` connection cannot be
    /// configured or initialized.
    pub fn in_memory(conversation_id: ConversationId) -> Result<Self, ConversationStoreError> {
        count_conversation_store_open();
        let mut connection = Connection::open_in_memory()
            .map_err(|error| crate::sqlite::sqlite_error(&error, format!("in-memory: {error}")))?;
        configure_connection(&mut connection, true)?;
        Self::from_connection(conversation_id, connection)
    }
    pub fn from_connection(
        conversation_id: ConversationId,
        mut connection: Connection,
    ) -> Result<Self, ConversationStoreError> {
        create_schema(&mut connection)?;
        bind_identity(&mut connection, &conversation_id)?;
        Self::from_validated_connection(conversation_id, connection)
    }
    pub(super) fn open_fork_parent(
        conversation_id: ConversationId,
        database: &Path,
    ) -> Result<Self, ConversationStoreError> {
        let connection =
            Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|error| super::sqlite_error(&error, "open tree fork parent"))?;
        register_integrity_function(&connection)?;
        let row = conversation_row(&connection, &conversation_id, true)?;
        Self::from_bound_connection(conversation_id, connection, row)
    }

    pub fn from_validated_connection(
        conversation_id: ConversationId,
        connection: Connection,
    ) -> Result<Self, ConversationStoreError> {
        let row = conversation_row(&connection, &conversation_id, false)?;
        Self::from_bound_connection(conversation_id, connection, row)
    }

    fn from_bound_connection(
        conversation_id: ConversationId,
        connection: Connection,
        row: i64,
    ) -> Result<Self, ConversationStoreError> {
        check_session_format(&connection, false)?;
        super::schedule::reject_legacy(&connection, row)?;
        let scope = ConversationScope::install(&connection)?;
        scope.bind(&conversation_id, row);
        let forked: bool = connection
            .query_row(
                "SELECT parent_id IS NOT NULL FROM conversations WHERE id=?1",
                [row],
                |row| row.get(0),
            )
            .map_err(|error| super::sqlite_error(&error, "read Conversation parent"))?;
        if forked {
            super::forks::select_views(&connection, true)?;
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
        let history_cache = history_cache::Owner::new(forked.then_some(row));
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| super::sqlite_error(&error, "read mutation dependencies"))?;
        let columns = super::mutations::Columns::read(&transaction)?;
        let schema = SchemaVersions::read(&transaction)?;
        let event_guard =
            event_insert::Guard::new(&transaction, schema, Arc::clone(&history_cache));
        transaction
            .commit()
            .map_err(|error| super::sqlite_error(&error, "finish reading mutation dependencies"))?;
        let append_validation =
            append_validation::Owner::new(schema.main, Arc::clone(&history_cache));
        let response = observation_response::Owner::new(schema);
        let transaction_writes = Arc::new(AtomicBool::new(false));
        let rollback_writes = Arc::clone(&transaction_writes);
        let rollback = Arc::clone(&append_validation);
        connection
            .rollback_hook(Some(move || {
                if rollback_writes.swap(false, Ordering::AcqRel) {
                    rollback.invalidate();
                }
            }))
            .map_err(|error| storage(format!("install canonical rollback observer: {error}")))?;
        columns.install(
            &connection,
            Arc::clone(&history_cache),
            Arc::clone(&append_validation),
            Arc::clone(&response),
            Arc::clone(&transaction_writes),
        )?;
        let mut store = Self::from_connection_owner(
            conversation_id,
            Arc::new(ConnectionOwner {
                held_publication: Mutex::default(),
                hook_clock: crate::sqlite::hooks::HookClock::default(),
                available: Mutex::new(ConnectionSlot::new(connection)),
                history_cache,
                append_validation,
                response,
                request_read: Mutex::default(),
                event_guard,
                transaction_writes,
                wake: Condvar::new(),
                poisoned: AtomicBool::new(false),
                lease_generation: AtomicU64::new(0),
                active_interrupt: Mutex::new(None),
            }),
        );
        store.scope = Some((scope, row, forked));
        Ok(store)
    }
}
