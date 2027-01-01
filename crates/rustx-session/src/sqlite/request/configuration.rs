//! Content-addressed prompt, tool catalog and frozen request images.
mod images;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{Connection, RequestSnapshot, Sha256, StoreError, Transaction, storage};
use images::{Image, ImageDigests, Images};
use rusqlite::OptionalExtension;
use rustx_transcript::context::assembly::AcceptedSystemSection;
use rustx_transcript::tools::types::ModelToolDefinition;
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
pub const MATERIALIZED_BYTES_SQL: &str = "CASE WHEN octet_length(snapshot_json)>67108864+?3 THEN 67108865 WHEN json_type(snapshot_json)='object' THEN octet_length(snapshot_json)+coalesce((SELECT sum(octet_length(content)) FROM documents WHERE scope=rustx_conversation_row() AND ((kind='system-prompt' AND key=json_extract(snapshot_json,'$.prompt_digest')) OR (kind='tool-catalog' AND key=json_extract(snapshot_json,'$.catalog_digest')))),0)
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

fn metadata_fields(s: &RequestSnapshot) -> usize {
    33 + usize::from(s.code_mode.is_some())
        + usize::from(s.continuation.is_some())
        + usize::from(s.unresolved_output_carryover_source.is_some())
        + usize::from(s.unresolved_output_carryover.is_some())
        + usize::from(s.unresolved_output_carryover_anchor.is_some())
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
            transient_retries: _,
            overflow_retries: _,
            workflow_feedback: _,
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
        let fields = metadata_fields(s);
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
        field!(transient_retries);
        field!(overflow_retries);
        if s.workflow_feedback.is_some() {
            field!(workflow_feedback);
        }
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
pub(super) fn encode(value: &impl Serialize, limit: usize) -> Result<String, StoreError> {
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
fn invalid(detail: &str) -> StoreError {
    StoreError::InvalidReference(detail.into())
}
fn materialized_bytes(metadata: usize, configuration: usize) -> Result<usize, StoreError> {
    metadata
        .checked_add(configuration)
        .and_then(|bytes| bytes.checked_sub(NORMALIZATION_OVERHEAD))
        .ok_or_else(|| invalid("frozen request configuration byte geometry"))
}

struct FrozenDocument {
    digest: String,
    json: String,
}

impl FrozenDocument {
    fn capture(payload: &impl Serialize) -> Result<Self, StoreError> {
        let json = encode(payload, MAX_BYTES)?;
        Ok(Self {
            digest: digest(&json),
            json,
        })
    }

    fn matches(&self, connection: &Connection, kind: &str) -> Result<Option<bool>, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        CONFIGURATION_BYTE_PROBES.with(|count| count.set(count.get() + 1));
        connection.prepare_cached(
            "SELECT content=?3 COLLATE BINARY FROM documents WHERE kind=?1 AND key=?2 AND scope=rustx_conversation_row()",
        ).and_then(|mut statement| statement.query_row(rusqlite::params![kind, self.digest, self.json], |row| row.get(0)))
        .optional().map_err(|error| storage(error.to_string()))
    }

    fn persist(
        &self,
        transaction: &Transaction<'_>,
        scope: &str,
        kind: &str,
    ) -> Result<(), StoreError> {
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

    fn bounded(key: String, json: Option<String>, limit: usize) -> Result<Self, StoreError> {
        let json = json.ok_or_else(|| {
            if limit >= MAX_BYTES {
                invalid("frozen request record exceeds the byte budget")
            } else {
                crate::context_resources::bound(
                    "historical frozen request exceeds materialization bound",
                )
            }
        })?;
        Self::verified(key, json)
    }

    fn verified(key: String, json: String) -> Result<Self, StoreError> {
        if digest(&json) != key {
            return Err(invalid("frozen request configuration integrity mismatch"));
        }
        Ok(Self { digest: key, json })
    }
}

struct FreshConfiguration {
    images: Images,
    prompt: FrozenDocument,
    catalog: FrozenDocument,
}

impl FreshConfiguration {
    fn capture(snapshot: &RequestSnapshot) -> Result<Self, StoreError> {
        Ok(Self {
            images: snapshot
                .images
                .iter()
                .map(|(id, png)| Ok((id.clone(), Image::capture(png)?)))
                .collect::<Result<_, StoreError>>()?,
            prompt: FrozenDocument::capture(&PromptRef {
                effective_system_prompt: &snapshot.effective_system_prompt,
                system_sections: &snapshot.system_sections,
            })?,
            catalog: FrozenDocument::capture(&snapshot.tool_definitions)?,
        })
    }

    fn bytes(&self) -> usize {
        self.prompt.json.len()
            + self.catalog.json.len()
            + self.images.values().map(Image::overhead).sum::<usize>()
    }
}

pub fn catalog_at(
    connection: &Connection,
    start: u64,
) -> Result<Vec<ModelToolDefinition>, StoreError> {
    let (key, json) = connection.query_row_cached(
        "SELECT c.key, CASE WHEN octet_length(c.content)<=?2 THEN c.content END
         FROM request_documents r CROSS JOIN documents c ON c.scope=r.scope AND c.kind='tool-catalog' AND c.key=r.request_catalog_digest
         WHERE r.kind='request' AND r.wire_sequence=?1 AND r.scope=rustx_conversation_row()",
        rusqlite::params![start, MAX_BYTES], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(|error| storage(error.to_string()))?
    .ok_or_else(|| invalid("frozen request configuration is unavailable"))?;
    let catalog = FrozenDocument::bounded(key, json, MAX_BYTES)?;
    crate::sqlite::decode(&catalog.json, "frozen tool catalog")
}

pub(super) struct StoredConfiguration {
    pub json: String,
    pub prompt_digest: String,
    pub catalog_digest: String,
    pub schema_digest: Option<[u8; 32]>,
}

pub(crate) fn persist_direct_catalog(
    transaction: &Transaction<'_>,
    scope: &str,
    declarations: &crate::DirectDeclarations,
) -> Result<String, StoreError> {
    let catalog = FrozenDocument::capture(&declarations.tools)?;
    catalog.persist(transaction, scope, CATALOG)?;
    Ok(catalog.digest)
}

// Resolve both the current owner and its catalog in one SQLite snapshot.
// Only project presentation fields from a request. Checkpoint owners already
// carry those fields directly, and directory-only callers need no catalog.
fn presentation(
    connection: &Connection,
    with_catalog: bool,
) -> Result<Option<(Presentation, Option<String>)>, StoreError> {
    let (has_owner, fields, catalog): (bool, Option<String>, Option<String>) = connection.query_row_cached(
        "WITH active AS (
            SELECT record->>'$.tools' AS owner FROM conversations WHERE rowid=rustx_conversation_row()
         ), current AS MATERIALIZED (
            SELECT owner IS NOT NULL AS present,
                CASE WHEN typeof(owner)='integer' THEN (
                    SELECT json_extract(content,'$.snapshot.tool_mode','$.snapshot.catalog_digest','$.snapshot.code_mode')
                    FROM request_documents WHERE wire_sequence=active.owner
                ) ELSE json_extract(owner,'$.tool_mode','$.catalog_digest','$.code_mode') END AS fields
            FROM active
         )
         SELECT present, fields, CASE WHEN ?1 THEN (
            SELECT CASE WHEN octet_length(content)<=?2 THEN content END FROM documents
            WHERE scope=rustx_conversation_row() AND kind='tool-catalog' AND key=fields->>1
         ) END FROM current",
        rusqlite::params![with_catalog, MAX_BYTES], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|error| storage(error.to_string()))?;
    match fields {
        Some(json) => Ok(Some((
            crate::sqlite::decode(&json, "tool presentation")?,
            catalog,
        ))),
        None if has_owner => Err(invalid("missing tool presentation")),
        None => Ok(None),
    }
}

#[derive(serde::Deserialize)]
struct Presentation {
    mode: rustx_declarations::capabilities::selection::CodeMode,
    key: String,
    directory: Option<crate::CodeModeState>,
}

pub(super) fn code_mode_state(
    connection: &Connection,
) -> Result<Option<crate::CodeModeState>, StoreError> {
    Ok(presentation(connection, false)?.and_then(|(state, _)| state.directory))
}

pub(super) fn tool_presentation(
    connection: &Connection,
) -> Result<Option<crate::request::ToolPresentation>, StoreError> {
    let Some((state, catalog)) = presentation(connection, true)? else {
        return Ok(None);
    };
    let catalog = FrozenDocument::verified(
        state.key,
        catalog.ok_or_else(|| {
            invalid("frozen tool catalog is unavailable or exceeds the byte budget")
        })?,
    )?;
    Ok(Some(crate::request::ToolPresentation {
        directory: state.directory,
        declarations: crate::DirectDeclarations {
            mode: state.mode,
            tools: crate::sqlite::decode(&catalog.json, "frozen tool catalog")?,
        },
    }))
}

pub(super) fn persist(
    connection: &Transaction<'_>,
    scope: &str,
    snapshot: &RequestSnapshot,
    input_bytes: usize,
    known: Option<(&str, &str)>,
) -> Result<StoredConfiguration, StoreError> {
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
    for image in configuration.images.values() {
        image.persist(connection)?;
    }
    if known.is_none_or(|(prompt, _)| prompt != configuration.prompt.digest) {
        configuration.prompt.persist(connection, scope, PROMPT)?;
    }
    if known.is_none_or(|(_, catalog)| catalog != configuration.catalog.digest) {
        configuration.catalog.persist(connection, scope, CATALOG)?;
    }
    Ok(StoredConfiguration {
        json,
        prompt_digest: configuration.prompt.digest,
        catalog_digest: configuration.catalog.digest,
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
) -> Result<(RequestSnapshot, FreshConfiguration, usize), StoreError> {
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
    let (prompt_json, catalog_json) = connection
        .query_row_cached(
            "SELECT CASE WHEN octet_length(p.content)<=?3 THEN p.content END,
                CASE WHEN octet_length(p.content)+octet_length(c.content)<=?3 THEN c.content END
         FROM documents p JOIN documents c ON c.scope=p.scope AND c.kind='tool-catalog' AND c.key=?2
         WHERE p.scope=rustx_conversation_row() AND p.kind='system-prompt' AND p.key=?1",
            rusqlite::params![prompt_digest, catalog_digest, configuration_limit],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
        .ok_or_else(|| invalid("frozen request configuration is unavailable"))?;
    let prompt = FrozenDocument::bounded(prompt_digest, prompt_json, configuration_limit)?;
    let catalog = FrozenDocument::bounded(
        catalog_digest,
        catalog_json,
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
) -> Result<(RequestSnapshot, usize), StoreError> {
    let (mut snapshot, configuration, bytes) = read(connection, json, max_bytes)?;
    decode_configuration(&mut snapshot, &configuration)?;
    Ok((snapshot, bytes))
}

fn decode_configuration(
    snapshot: &mut RequestSnapshot,
    configuration: &FreshConfiguration,
) -> Result<(), StoreError> {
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
