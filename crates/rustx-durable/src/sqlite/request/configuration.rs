//! Content-addressed prompt, tool catalog and frozen request images.
mod images;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    Arc, Connection, ConversationStoreError, RequestSnapshot, Sha256, Transaction, storage,
};
use images::{Image, ImageDigests, Images};
use rusqlite::OptionalExtension;
use rustx_types::context::assembly::AcceptedSystemSection;
use rustx_types::tools::types::ModelToolDefinition;
use serde::{Deserialize, Serialize, ser::SerializeStruct};
use sha2::Digest;

pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
const REFERENCE_BYTES: usize = b"\"prompt_digest\":\"\",\"catalog_digest\":\"\",".len() + 128;
const EMPTY_CONFIGURATION_BYTES: usize =
    br#"{"effective_system_prompt":"","system_sections":[],"tool_definitions":[]}"#.len()
        - br#""tool_definitions":,"#.len();

const PROMPT: &str = "system-prompt";
const CATALOG: &str = "tool-catalog";
pub const NORMALIZATION_OVERHEAD: usize =
    REFERENCE_BYTES + EMPTY_CONFIGURATION_BYTES + br#""image_digests":{},"#.len();
pub const MATERIALIZED_BYTES_SQL: &str = "CASE WHEN octet_length(snapshot_json)>67108864+?3 THEN 67108865 WHEN json_type(snapshot_json)='object' THEN octet_length(snapshot_json)+coalesce((SELECT sum(octet_length(content)) FROM document_revisions WHERE scope=rustx_conversation_row() AND ((kind='system-prompt' AND key=json_extract(snapshot_json,'$.prompt_digest')) OR (kind='tool-catalog' AND key=json_extract(snapshot_json,'$.catalog_digest')))),0)
 + coalesce((SELECT sum(i.json_bytes-66) FROM json_each(snapshot_json,'$.image_digests') d JOIN request_images i ON i.digest=d.value),0)-?3 ELSE octet_length(snapshot_json) END";

#[derive(Serialize)]
struct PromptRef<'a> {
    effective_system_prompt: &'a str,
    system_sections: &'a [AcceptedSystemSection],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prompt {
    effective_system_prompt: String,
    system_sections: Vec<AcceptedSystemSection>,
}
#[derive(Deserialize)]
struct Metadata {
    image_digests: ImageDigests,
    prompt_digest: String,
    catalog_digest: String,
    #[serde(flatten)]
    snapshot: RequestSnapshot,
}

struct MetadataRef<'a> {
    image_digests: &'a Images,
    snapshot: &'a RequestSnapshot,
    prompt_digest: &'a str,
    catalog_digest: &'a str,
    response_schema: Option<&'a serde_json::value::RawValue>,
}
impl Serialize for MetadataRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = self.snapshot;
        let RequestSnapshot {
            tool_mode: _,
            code_mode: _,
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
            hook_context: _,
            permission_mode: _,
            permission_task_message: _,
        } = s;
        let fields = 32
            + usize::from(s.code_mode.is_some())
            + usize::from(s.continuation.is_some())
            + usize::from(s.unresolved_output_carryover_source.is_some())
            + usize::from(s.unresolved_output_carryover.is_some())
            + usize::from(s.unresolved_output_carryover_anchor.is_some());
        let mut state = serializer.serialize_struct("NativeRequestMetadata", fields)?;
        state.serialize_field("prompt_digest", self.prompt_digest)?;
        state.serialize_field("catalog_digest", self.catalog_digest)?;
        macro_rules! field {
            ($field:ident) => {
                state.serialize_field(stringify!($field), &s.$field)?
            };
        }
        field!(tool_mode);
        if s.code_mode.is_some() {
            field!(code_mode);
        }
        field!(tool_associations);
        field!(history_cut);
        state.serialize_field("input", &[] as &[u8])?;
        state.serialize_field("images", &Images::new())?;
        state.serialize_field("image_digests", self.image_digests)?;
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
        state.serialize_field("response_schema", &self.response_schema)?;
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
        field!(hook_context);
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
pub(super) fn encode(
    value: &impl Serialize,
    limit: usize,
) -> Result<String, ConversationStoreError> {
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
) -> Result<usize, ConversationStoreError> {
    metadata
        .checked_add(configuration)
        .and_then(|bytes| bytes.checked_sub(NORMALIZATION_OVERHEAD))
        .ok_or_else(|| invalid("frozen request configuration byte geometry"))
}

/// Exact serialized bytes produced from admitted typed values or a successful
/// typed read. This is never accepted by digest alone: each use compares the
/// actual SQLite cell, in the caller's snapshot, as a binary byte string.
struct FrozenDocument {
    digest: String,
    json: String,
}

impl FrozenDocument {
    fn capture(payload: &impl Serialize) -> Result<Self, ConversationStoreError> {
        let json = encode(payload, MAX_BYTES)?;
        Ok(Self {
            digest: digest(&json),
            json,
        })
    }

    fn matches(
        &self,
        connection: &Connection,
        kind: &str,
    ) -> Result<Option<bool>, ConversationStoreError> {
        connection.prepare_cached(
            "SELECT CAST(content AS BLOB)=?3 FROM addressed_revisions WHERE kind=?1 AND key=?2 AND scope=rustx_conversation_row()",
        ).and_then(|mut statement| statement.query_row(rusqlite::params![kind, self.digest, self.json.as_bytes()], |row| row.get(0)))
        .optional().map_err(|error| storage(error.to_string()))
    }

    fn persist(
        &self,
        transaction: &Transaction<'_>,
        scope: &str,
        kind: &str,
    ) -> Result<(), ConversationStoreError> {
        match self.matches(transaction, kind)? {
            Some(true) => Ok(()),
            Some(false) => Err(invalid("frozen request configuration integrity mismatch")),
            None => crate::records::documents::create_document_base(
                transaction,
                scope,
                kind,
                &self.digest,
                None,
                &self.json,
            )
            .map(|_| ()),
        }
    }

    fn read(
        connection: &Connection,
        kind: &str,
        key: String,
        limit: usize,
    ) -> Result<Self, ConversationStoreError> {
        let json: Option<String> = connection.prepare_cached(
            "SELECT CASE WHEN octet_length(content)<=?3 THEN content END FROM addressed_revisions WHERE kind=?1 AND key=?2 AND scope=rustx_conversation_row()",
        ).and_then(|mut statement| statement.query_row(rusqlite::params![kind, key, limit], |row| row.get(0)))
        .optional().map_err(|error| storage(error.to_string()))?
        .ok_or_else(|| invalid("frozen request configuration is unavailable"))?;
        let json = json.ok_or_else(|| {
            if limit >= MAX_BYTES {
                invalid("frozen request record exceeds the byte budget")
            } else {
                crate::context_resources::bound(
                    "historical frozen request exceeds materialization bound",
                )
            }
        })?;
        if digest(&json) != key {
            return Err(invalid("frozen request configuration integrity mismatch"));
        }
        Ok(Self { digest: key, json })
    }
}

pub struct FreshConfiguration {
    images: Images,
    prompt: FrozenDocument,
    catalog: FrozenDocument,
}

impl FreshConfiguration {
    pub fn capture(snapshot: &RequestSnapshot) -> Result<Self, ConversationStoreError> {
        Ok(Self {
            images: snapshot
                .images
                .iter()
                .map(|(id, png)| Ok((id.clone(), Image::capture(png)?)))
                .collect::<Result<_, ConversationStoreError>>()?,
            prompt: FrozenDocument::capture(&PromptRef {
                effective_system_prompt: &snapshot.effective_system_prompt,
                system_sections: &snapshot.system_sections,
            })?,
            catalog: FrozenDocument::capture(&snapshot.tool_definitions)?,
        })
    }

    pub(super) fn catalog_digest(&self) -> &str {
        &self.catalog.digest
    }

    fn bytes(&self) -> usize {
        self.prompt.json.len()
            + self.catalog.json.len()
            + self.images.values().map(Image::overhead).sum::<usize>()
    }

    fn matches(&self, connection: &Connection) -> Result<bool, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        CONFIGURATION_BYTE_PROBES.with(|count| count.set(count.get() + 1));
        for image in self.images.values() {
            if !image.matches(connection)? {
                return Ok(false);
            }
        }
        Ok(self.prompt.matches(connection, PROMPT)? == Some(true)
            && self.catalog.matches(connection, CATALOG)? == Some(true))
    }

    pub fn authenticate(&self, connection: &Connection) -> Result<(), ConversationStoreError> {
        if !self.matches(connection)? {
            return Err(invalid("frozen request configuration integrity mismatch"));
        }
        Ok(())
    }
}

pub fn catalog_at(
    connection: &Connection,
    start: u64,
) -> Result<Vec<ModelToolDefinition>, ConversationStoreError> {
    let key = connection.query_row(
        "SELECT request_catalog_digest FROM request_documents WHERE kind='request' AND wire_sequence=?1 AND scope=rustx_conversation_row()",
        [start], |row| row.get(0),
    ).map_err(|error| storage(error.to_string()))?;
    let catalog = FrozenDocument::read(connection, CATALOG, key, MAX_BYTES)?;
    crate::sqlite::decode(&catalog.json, "frozen tool catalog")
}

/// Only the exact transaction borrowed here may reuse this decoded request.
/// Metadata integrity and sequence checks remain with each caller; the shared payload
/// must still equal the previously typed-decoded bytes on every reuse. No
/// result or authority survives COMMIT, rollback, or a different transaction.
pub struct Validation<'transaction, 'connection> {
    transaction: &'transaction Transaction<'connection>,
    request: Option<ValidatedRequest>,
}
struct ValidatedRequest {
    metadata: String,
    configuration: FreshConfiguration,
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
            && request.configuration.matches(self.transaction)?
        {
            return Ok(Arc::clone(&request.snapshot));
        }
        self.request = None;
        let (mut snapshot, configuration, _) = read(self.transaction, json, MAX_BYTES)?;
        decode_configuration(&mut snapshot, &configuration)?;
        let snapshot = Arc::new(snapshot);
        self.request = Some(ValidatedRequest {
            metadata: json.to_owned(),
            configuration,
            snapshot: Arc::clone(&snapshot),
        });
        Ok(snapshot)
    }
}

pub(super) struct StoredConfiguration {
    pub json: String,
    pub documents: FreshConfiguration,
    pub schema_digest: Option<[u8; 32]>,
}

pub(crate) fn persist_direct_catalog(
    transaction: &Transaction<'_>,
    scope: &str,
    declarations: &crate::DirectDeclarations,
) -> Result<String, ConversationStoreError> {
    let catalog = FrozenDocument::capture(&declarations.tools)?;
    catalog.persist(transaction, scope, CATALOG)?;
    Ok(catalog.digest)
}

fn presentation(connection: &Connection) -> Result<Option<Presentation>, ConversationStoreError> {
    let (has_owner, fields): (bool, Option<String>) = connection.query_row_cached(
        "WITH active AS (SELECT record->>'$.tools' AS owner FROM conversations WHERE rowid=rustx_conversation_row())
         SELECT owner IS NOT NULL, json_extract(CASE WHEN typeof(owner)='integer' THEN
             (SELECT content->'$.snapshot' FROM request_documents WHERE kind='request' AND wire_sequence=active.owner AND scope=rustx_conversation_row())
             ELSE owner END, '$.tool_mode', '$.catalog_digest', '$.code_mode') FROM active",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(|error| storage(error.to_string()))?;
    match fields {
        Some(json) => crate::sqlite::decode(&json, "tool presentation").map(Some),
        None if has_owner => Err(invalid("missing tool presentation")),
        None => Ok(None),
    }
}

#[derive(serde::Deserialize)]
struct Presentation {
    mode: rustx_types::capabilities::selection::CodeMode,
    key: String,
    directory: Option<crate::CodeModeState>,
}

pub(super) fn code_mode_state(
    connection: &Connection,
) -> Result<Option<crate::CodeModeState>, ConversationStoreError> {
    Ok(presentation(connection)?.and_then(|state| state.directory))
}

pub(super) fn direct_declarations(
    connection: &Connection,
) -> Result<Option<crate::DirectDeclarations>, ConversationStoreError> {
    let Some(state) = presentation(connection)? else {
        return Ok(None);
    };
    let catalog = FrozenDocument::read(connection, CATALOG, state.key, MAX_BYTES)?;
    Ok(Some(crate::DirectDeclarations {
        mode: state.mode,
        tools: crate::sqlite::decode(&catalog.json, "frozen tool catalog")?,
    }))
}

pub(super) fn persist(
    connection: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    input_bytes: usize,
) -> Result<StoredConfiguration, ConversationStoreError> {
    let configuration = FreshConfiguration::capture(snapshot)?;
    let response_schema = snapshot
        .response_schema
        .as_ref()
        .map(serde_json::value::to_raw_value)
        .transpose()
        .map_err(|error| storage(format!("native request schema encoding: {error}")))?;
    let schema_digest = response_schema
        .as_ref()
        .map(|schema| Sha256::digest(schema.get().as_bytes()).into());
    let json = encode(
        &MetadataRef {
            image_digests: &configuration.images,
            snapshot,
            prompt_digest: &configuration.prompt.digest,
            catalog_digest: &configuration.catalog.digest,
            response_schema: response_schema.as_deref(),
        },
        MAX_BYTES + NORMALIZATION_OVERHEAD,
    )?;
    materialized_bytes(json.len(), configuration.bytes())?
        .checked_add(input_bytes.saturating_sub(2))
        .filter(|&bytes| bytes <= MAX_BYTES)
        .ok_or_else(|| invalid("frozen request exceeds storage byte budget"))?;
    let scope: String = connection
        .query_row("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(|error| storage(error.to_string()))?;
    for image in configuration.images.values() {
        image.persist(connection)?;
    }
    configuration.prompt.persist(connection, &scope, PROMPT)?;
    configuration.catalog.persist(connection, &scope, CATALOG)?;
    Ok(StoredConfiguration {
        json,
        documents: configuration,
        schema_digest,
    })
}

/// Authenticates the reference and exact shared bytes on every native read.
/// This is deliberately not an unchecked process-local cache: direct SQLite
/// changes and trigger effects remain visible in the caller's transaction.
fn read(
    connection: &Connection,
    json: &str,
    max_bytes: usize,
) -> Result<(RequestSnapshot, FreshConfiguration, usize), ConversationStoreError> {
    let Metadata {
        prompt_digest,
        catalog_digest,
        image_digests,
        mut snapshot,
    } = crate::sqlite::decode(json, "native request metadata")?;
    if [prompt_digest.as_str(), catalog_digest.as_str()]
        .into_iter()
        .any(|digest| digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || !snapshot.effective_system_prompt.is_empty()
        || !snapshot.system_sections.is_empty()
        || !snapshot.tool_definitions.is_empty()
        || !snapshot.input.is_empty()
        || !snapshot.images.is_empty()
    {
        return Err(invalid(
            "normalized frozen request configuration has an invalid shape",
        ));
    }
    let configuration_limit = max_bytes
        .min(MAX_BYTES)
        .checked_add(NORMALIZATION_OVERHEAD)
        .and_then(|n| n.checked_sub(json.len()))
        .unwrap_or(0);
    let prompt = FrozenDocument::read(connection, PROMPT, prompt_digest, configuration_limit)?;
    let catalog = FrozenDocument::read(
        connection,
        CATALOG,
        catalog_digest,
        configuration_limit - prompt.json.len(),
    )?;
    let images = images::restore(
        connection,
        image_digests,
        &mut snapshot.images,
        configuration_limit - prompt.json.len() - catalog.json.len(),
    )?;
    let configuration = FreshConfiguration {
        images,
        prompt,
        catalog,
    };
    let bytes = materialized_bytes(json.len(), configuration.bytes())?;
    if bytes > MAX_BYTES {
        return Err(invalid("frozen request record exceeds the byte budget"));
    }
    if bytes > max_bytes {
        return Err(crate::context_resources::bound(
            "historical frozen request exceeds materialization bound",
        ));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    CONFIGURATION_READ_WORK.with(|work| {
        let (reads, bytes) = work.get();
        work.set((reads + 1, bytes + configuration.bytes()));
    });
    Ok((snapshot, configuration, bytes))
}

pub fn full(
    connection: &Connection,
    json: &str,
    max_bytes: usize,
) -> Result<(RequestSnapshot, usize), ConversationStoreError> {
    let (mut snapshot, configuration, bytes) = read(connection, json, max_bytes)?;
    decode_configuration(&mut snapshot, &configuration)?;
    Ok((snapshot, bytes))
}

fn decode_configuration(
    snapshot: &mut RequestSnapshot,
    configuration: &FreshConfiguration,
) -> Result<(), ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    CONFIGURATION_DECODES.with(|count| count.set(count.get() + 1));
    let prompt: Prompt = crate::sqlite::decode(&configuration.prompt.json, "frozen system prompt")?;
    snapshot.effective_system_prompt = prompt.effective_system_prompt;
    snapshot.system_sections = prompt.system_sections;
    snapshot.tool_definitions =
        crate::sqlite::decode(&configuration.catalog.json, "frozen tool catalog")?;
    Ok(())
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static CONFIGURATION_READ_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    pub static CONFIGURATION_BYTE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static CONFIGURATION_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
