//! Native request configuration sharing. The request manifest binds the exact
//! configuration bytes by digest; a transaction's first scalar validation uses
//! the same typed decoder as full historical reconstruction. Later validations
//! reuse that owner only after comparing the current stored bytes exactly.
use super::{
    Arc, Connection, ConversationStoreError, RequestSnapshot, Sha256, Transaction, storage,
};
use rusqlite::OptionalExtension;
use rustx_types::context::assembly::AcceptedSystemSection;
use rustx_types::tools::types::ModelToolDefinition;
use serde::{Deserialize, Serialize, ser::SerializeStruct};
use sha2::Digest;

const ASSOCIATION_FIELD_BYTES: usize = b"\"association_binding\":,".len();
const MAX_BYTES: usize = 64 * 1024 * 1024;
const REFERENCE_BYTES: usize = b"\"configuration_digest\":\"\",".len() + 64;
const EMPTY_CONFIGURATION_BYTES: usize =
    br#"{"effective_system_prompt":"","system_sections":[],"tool_definitions":[]}"#.len();

// ?3 supplies NORMALIZATION_OVERHEAD. Oversized/invalid metadata never enters
// JSON extraction, and SQLite checks the reconstructed size before Rust owns it.
// Native metadata also carries a bounded numeric association-root binding.
pub const NORMALIZATION_OVERHEAD: usize = REFERENCE_BYTES + EMPTY_CONFIGURATION_BYTES;
pub const MATERIALIZED_BYTES_SQL: &str = "CASE WHEN octet_length(snapshot_json)>67109466 THEN 67108865 WHEN json_valid(snapshot_json) THEN octet_length(snapshot_json)+coalesce((SELECT octet_length(content) FROM document_revisions WHERE kind='request-configuration' AND key=json_extract(snapshot_json,'$.configuration_digest') AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)),0)-?3-octet_length(json_extract(snapshot_json,'$.association_binding'))-23 ELSE octet_length(snapshot_json) END";

#[derive(Serialize)]
struct ConfigurationRef<'a> {
    effective_system_prompt: &'a str,
    system_sections: &'a [AcceptedSystemSection],
    tool_definitions: &'a [ModelToolDefinition],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    effective_system_prompt: String,
    system_sections: Vec<AcceptedSystemSection>,
    tool_definitions: Vec<ModelToolDefinition>,
}
#[derive(Deserialize)]
struct Metadata {
    configuration_digest: String,
    association_binding: super::associations::Binding,
    #[serde(flatten)]
    snapshot: RequestSnapshot,
}

struct MetadataRef<'a> {
    snapshot: &'a RequestSnapshot,
    configuration_digest: &'a str,
    association_binding: &'a super::associations::Binding,
}
impl Serialize for MetadataRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = self.snapshot;
        // Every frozen fact must have an explicit storage decision.
        let RequestSnapshot {
            response_schema: _,
            tool_associations: _,
            history_cut: _,
            input: _,
            images: _,
            semantic_input_fingerprint: _,
            request_id: _,
            identity: _,
            provisional_message_id: _,
            canonical_frontier: _,
            effective_system_prompt: _,
            system_sections: _,
            runtime_resource_revision: _,
            invocation: _,
            provider_id: _,
            max_retries: _,
            retry_delay_ms: _,
            context_window_tokens: _,
            profile: _,
            tool_definitions: _,
            capability_revision: _,
            context_generation: _,
            continuation: _,
            continuation_source: _,
            request_context_ids: _,
            unresolved_output_carryover_source: _,
            unresolved_output_carryover: _,
            unresolved_output_carryover_anchor: _,
            contributions: _,
            permission_mode: _,
            permission_task_message: _,
        } = s;
        let fields = 29
            + usize::from(s.continuation.is_some())
            + usize::from(s.unresolved_output_carryover_source.is_some())
            + usize::from(s.unresolved_output_carryover.is_some())
            + usize::from(s.unresolved_output_carryover_anchor.is_some());
        let mut state = serializer.serialize_struct("NativeRequestMetadata", fields)?;
        state.serialize_field("configuration_digest", self.configuration_digest)?;
        macro_rules! field {
            ($field:ident) => {
                state.serialize_field(stringify!($field), &s.$field)?
            };
        }
        state.serialize_field("tool_associations", &[] as &[u8])?;
        state.serialize_field("association_binding", self.association_binding)?;
        field!(history_cut);
        state.serialize_field("input", &[] as &[u8])?;
        field!(images);
        field!(semantic_input_fingerprint);
        field!(request_id);
        field!(identity);
        field!(provisional_message_id);
        field!(canonical_frontier);
        state.serialize_field("effective_system_prompt", "")?;
        state.serialize_field("system_sections", &[] as &[u8])?;
        field!(runtime_resource_revision);
        field!(invocation);
        field!(provider_id);
        field!(max_retries);
        field!(retry_delay_ms);
        field!(context_window_tokens);
        field!(profile);
        field!(response_schema);
        state.serialize_field("tool_definitions", &[] as &[u8])?;
        field!(capability_revision);
        field!(context_generation);
        if s.continuation.is_some() {
            field!(continuation);
        }
        field!(continuation_source);
        field!(permission_mode);
        field!(permission_task_message);
        field!(request_context_ids);
        if s.unresolved_output_carryover_source.is_some() {
            field!(unresolved_output_carryover_source);
        }
        if s.unresolved_output_carryover.is_some() {
            field!(unresolved_output_carryover);
        }
        if s.unresolved_output_carryover_anchor.is_some() {
            field!(unresolved_output_carryover_anchor);
        }
        field!(contributions);
        state.end()
    }
}

struct BoundedBytes {
    bytes: Vec<u8>,
    limit: usize,
}
impl std::io::Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self
            .bytes
            .len()
            .checked_add(bytes.len())
            .is_none_or(|n| n > self.limit)
        {
            return Err(std::io::Error::other(
                "frozen request exceeds storage byte budget",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn encode(value: &impl Serialize, limit: usize) -> Result<String, ConversationStoreError> {
    let mut output = BoundedBytes {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut output, value)
        .map_err(|error| storage(format!("native request encoding: {error}")))?;
    String::from_utf8(output.bytes).map_err(|error| storage(error.to_string()))
}
fn digest(bytes: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"rustx-native-request-configuration-v1\0");
    digest.update(bytes.as_bytes());
    format!("{:x}", digest.finalize())
}
fn invalid(detail: &str) -> ConversationStoreError {
    ConversationStoreError::InvalidReference(detail.into())
}
fn materialized_bytes(
    metadata: usize,
    configuration: usize,
    binding: &super::associations::Binding,
) -> Result<usize, ConversationStoreError> {
    let binding_bytes = serde_json::to_vec(binding)
        .map_err(|e| storage(e.to_string()))?
        .len()
        + ASSOCIATION_FIELD_BYTES;
    metadata
        .checked_sub(binding_bytes)
        .and_then(|n| n.checked_sub(REFERENCE_BYTES))
        .and_then(|n| n.checked_add(configuration))
        .and_then(|n| n.checked_sub(EMPTY_CONFIGURATION_BYTES))
        .ok_or_else(|| invalid("frozen request configuration byte geometry"))
}

/// Exact serialized bytes produced from admitted typed values or a successful
/// typed read. This is never accepted by digest alone: each use compares the
/// actual SQLite cell, in the caller's snapshot, as a binary byte string.
pub struct FreshConfiguration {
    digest: String,
    json: String,
}
impl FreshConfiguration {
    pub fn capture(snapshot: &RequestSnapshot) -> Result<Self, ConversationStoreError> {
        let json = encode(
            &ConfigurationRef {
                effective_system_prompt: &snapshot.effective_system_prompt,
                system_sections: &snapshot.system_sections,
                tool_definitions: &snapshot.tool_definitions,
            },
            MAX_BYTES,
        )?;
        Ok(Self {
            digest: digest(&json),
            json,
        })
    }

    #[must_use]
    pub fn identity(&self) -> &str {
        &self.digest
    }

    fn matches(&self, connection: &Connection) -> Result<Option<bool>, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        CONFIGURATION_BYTE_PROBES.with(|count| count.set(count.get() + 1));
        connection
            .prepare_cached(
                "SELECT octet_length(content)=?2 AND CAST(content AS BLOB)=?3 FROM document_revisions WHERE kind='request-configuration' AND key=?1 AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)",
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
            .query_row(rusqlite::params![self.digest, self.json.len(), self.json.as_bytes()], |row| row.get(0))
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))
    }

    pub fn authenticate(&self, connection: &Connection) -> Result<(), ConversationStoreError> {
        if self.matches(connection)? != Some(true) {
            return Err(invalid("frozen request configuration integrity mismatch"));
        }
        Ok(())
    }
}

/// Only the exact transaction borrowed here may reuse this decoded request.
/// Metadata/root/sequence checks remain with each caller; the shared payload
/// must still equal the previously typed-decoded bytes on every reuse. No
/// result or authority survives COMMIT, rollback, or a different transaction.
pub struct Validation<'transaction, 'connection> {
    transaction: &'transaction Transaction<'connection>,
    request: Option<ValidatedRequest>,
}
struct ValidatedRequest {
    metadata: String,
    configuration: FreshConfiguration,
    association_binding: super::associations::Binding,
    snapshot: Arc<RequestSnapshot>,
}
impl<'transaction, 'connection> Validation<'transaction, 'connection> {
    #[must_use]
    pub fn new(transaction: &'transaction Transaction<'connection>) -> Self {
        Self {
            transaction,
            request: None,
        }
    }

    #[must_use]
    pub fn transaction(&self) -> &'transaction Transaction<'connection> {
        self.transaction
    }

    pub fn metadata(&mut self, json: &str) -> Result<Arc<RequestSnapshot>, ConversationStoreError> {
        if let Some(request) = &self.request
            && request.metadata == json
            && request.configuration.matches(self.transaction)? == Some(true)
        {
            super::associations::validate_binding(self.transaction, &request.association_binding)?;
            return Ok(Arc::clone(&request.snapshot));
        }
        // A changed cell gets the original bounded, digest-authenticated typed
        // read. In particular, a coherently rehashed invalid JSON/type cannot
        // inherit validation from the prior request or configuration digest.
        self.request = None;
        let (mut snapshot, configuration, association_binding, _) =
            read(self.transaction, json, MAX_BYTES)?;
        decode_configuration(&mut snapshot, &configuration.json)?;
        let snapshot = Arc::new(snapshot);
        self.request = Some(ValidatedRequest {
            metadata: json.to_owned(),
            configuration,
            association_binding,
            snapshot: Arc::clone(&snapshot),
        });
        Ok(snapshot)
    }
}

/// Serializes borrowed data, stores a new configuration only on an exact-byte
/// miss, and returns the small per-request metadata. The enclosing transaction
/// owns rollback of both rows. No selected history or heavy configuration clone.
pub fn persist(
    connection: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    association_binding: &super::associations::Binding,
) -> Result<(String, FreshConfiguration), ConversationStoreError> {
    let configuration = FreshConfiguration::capture(snapshot)?;
    let json = encode(
        &MetadataRef {
            snapshot,
            configuration_digest: &configuration.digest,
            association_binding,
        },
        MAX_BYTES + REFERENCE_BYTES + 512,
    )?;
    let bytes = materialized_bytes(json.len(), configuration.json.len(), association_binding)?;
    if bytes > MAX_BYTES {
        return Err(invalid("frozen request exceeds storage byte budget"));
    }
    let association_limit = MAX_BYTES - bytes + 2;
    if snapshot
        .tool_associations
        .encoded_len_upper_bound()
        .is_none_or(|upper| upper > association_limit)
    {
        crate::context_resources::bounded_encoded_len(
            &snapshot.tool_associations,
            association_limit,
        )
        .map_err(|_| invalid("frozen request exceeds storage byte budget"))?;
    }
    match configuration.matches(connection)? {
        Some(true) => {}
        Some(false) => return Err(invalid("frozen request configuration integrity mismatch")),
        None => {
            let scope: String = connection
                .query_row(
                    "SELECT conversation_id FROM rustx_store WHERE id=1",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| storage(error.to_string()))?;
            crate::records::documents::create_document_base(
                connection,
                &scope,
                "request-configuration",
                &configuration.digest,
                None,
                &configuration.json,
            )?;
        }
    }
    Ok((json, configuration))
}

/// Authenticates the reference and exact shared bytes on every native read.
/// This is deliberately not an unchecked process-local cache: direct SQLite
/// changes and trigger effects remain visible in the caller's transaction.
fn read(
    connection: &Connection,
    json: &str,
    max_bytes: usize,
) -> Result<
    (
        RequestSnapshot,
        FreshConfiguration,
        super::associations::Binding,
        usize,
    ),
    ConversationStoreError,
> {
    let Metadata {
        configuration_digest,
        association_binding,
        snapshot,
    } = super::decode(json, "native request metadata")?;
    if configuration_digest.len() != 64
        || !configuration_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || !snapshot.effective_system_prompt.is_empty()
        || !snapshot.system_sections.is_empty()
        || !snapshot.tool_definitions.is_empty()
        || !snapshot.input.is_empty()
        || !snapshot.tool_associations.is_empty()
    {
        return Err(invalid(
            "normalized frozen request configuration has an invalid shape",
        ));
    }
    super::associations::validate_binding(connection, &association_binding)?;
    let configuration_limit = max_bytes
        .min(MAX_BYTES)
        .checked_add(NORMALIZATION_OVERHEAD)
        .and_then(|n| {
            n.checked_add(
                serde_json::to_vec(&association_binding).ok()?.len() + ASSOCIATION_FIELD_BYTES,
            )
        })
        .and_then(|n| n.checked_sub(json.len()))
        .unwrap_or(0);
    let (configuration, length): (Option<String>, usize) = connection.prepare_cached(
        "SELECT CASE WHEN octet_length(content)<=?2 THEN content END,octet_length(content) FROM document_revisions WHERE kind='request-configuration' AND key=?1 AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)"
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
        .query_row(rusqlite::params![configuration_digest, configuration_limit], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
        .ok_or_else(|| invalid("frozen request configuration is unavailable"))?;
    let bytes = materialized_bytes(json.len(), length, &association_binding)?;
    if bytes > MAX_BYTES {
        return Err(invalid("frozen request record exceeds the byte budget"));
    }
    if bytes > max_bytes {
        return Err(crate::context_resources::bound(
            "historical frozen request exceeds materialization bound",
        ));
    }
    let configuration = configuration
        .ok_or_else(|| invalid("frozen request configuration has an invalid storage shape"))?;
    #[cfg(any(test, feature = "test-hooks"))]
    CONFIGURATION_READ_WORK.with(|work| {
        let (reads, bytes) = work.get();
        work.set((reads + 1, bytes + configuration.len()));
    });
    if digest(&configuration) != configuration_digest {
        return Err(invalid("frozen request configuration integrity mismatch"));
    }
    Ok((
        snapshot,
        FreshConfiguration {
            digest: configuration_digest,
            json: configuration,
        },
        association_binding,
        bytes,
    ))
}

pub fn full(
    connection: &Connection,
    json: &str,
    max_bytes: usize,
) -> Result<(RequestSnapshot, usize), ConversationStoreError> {
    let (mut snapshot, configuration, association_binding, bytes) =
        read(connection, json, max_bytes)?;
    decode_configuration(&mut snapshot, &configuration.json)?;
    // A raw ID can be larger than its normalized wire label. Native fact
    // decoding has its own hard bound; the public logical budget below charges
    // the exact request-bound array, preserving the original byte geometry.
    let history = super::associations::load(connection, &association_binding, MAX_BYTES)?;
    let coordinates = association_binding.coordinates(&snapshot);
    snapshot.tool_associations = crate::model::occurrence::FrozenToolAssociations::from_history(
        history,
        snapshot.request_id.clone(),
        coordinates,
    );
    // Flat reconstruction keeps the same public byte budget, including IDs
    // bound only at read time. Never charge just the compact root descriptor.
    let association_bytes =
        crate::context_resources::bounded_encoded_len(&snapshot.tool_associations, max_bytes)?;
    let bytes = bytes
        .checked_add(association_bytes.saturating_sub(2))
        .ok_or_else(|| invalid("frozen request byte overflow"))?;
    if bytes > max_bytes {
        return Err(crate::context_resources::bound(
            "historical frozen request exceeds materialization bound",
        ));
    }
    Ok((snapshot, bytes))
}

fn decode_configuration(
    snapshot: &mut RequestSnapshot,
    json: &str,
) -> Result<(), ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    CONFIGURATION_DECODES.with(|count| count.set(count.get() + 1));
    let configuration: Configuration = super::decode(json, "native request configuration")?;
    snapshot.effective_system_prompt = configuration.effective_system_prompt;
    snapshot.system_sections = configuration.system_sections;
    snapshot.tool_definitions = configuration.tool_definitions;
    Ok(())
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static CONFIGURATION_READ_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    pub static CONFIGURATION_BYTE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static CONFIGURATION_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
