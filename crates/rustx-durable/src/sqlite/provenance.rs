//! Immutable bootstrap records and exact canonical Assistant membership.
use super::{
    Connection, ConversationStoreError, Digest, LineageSeed, MessageBlock, MessageId,
    OptionalExtension, Sha256, Transaction, canonical::read_inherited_occupancy, decode, encode,
    params, seq_to_i64, storage,
};
use crate::reading::TurnReadingProvenance;
use crate::response::CompletedResponseProvenance;
use crate::sqlite::statements::FixedStatements;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static TURN_HEADER_READ_WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
    static TURN_HEADER_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TURN_VALIDATION_COUNTS: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}

/// Decoded Turn payloads and complete Turn membership validations on this thread.
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_turn_validation_counts() -> (usize, usize) {
    TURN_VALIDATION_COUNTS.with(|counts| counts.replace((0, 0)))
}

/// Successful finite inherited header validations; no original payload is decoded.
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_turn_header_validations() -> usize {
    TURN_HEADER_VALIDATIONS.with(|count| count.replace(0))
}

/// Returned finite metadata rows and bytes, measured immediately after SQL guards.
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_turn_header_read_work() -> (usize, usize) {
    TURN_HEADER_READ_WORK.with(|work| work.replace((0, 0)))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CapturedTurnHeader<T, D = String> {
    ordinal: i64,
    payload_digest: D,
    value: T,
}

#[derive(Clone, Copy)]
pub enum TurnHeaderKind {
    Native,
    Observed,
}

fn turn_header_witness(kind: TurnHeaderKind, ordinal: i64, native: &str, bytes: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"rustx-inherited-turn-header\0");
    digest.update(match kind {
        TurnHeaderKind::Native => b"native".as_slice(),
        TurnHeaderKind::Observed => b"observed".as_slice(),
    });
    digest.update([0]);
    digest.update(ordinal.to_le_bytes());
    digest.update(native.as_bytes());
    digest.update(bytes);
    digest.finalize().into()
}

/// Called only in the existing optional native header savepoint. The original
/// validated digest/ordinal and exact encoded layout are bound on that same row.
pub fn write_turn_header<T: serde::Serialize>(
    connection: &Connection,
    ordinal: i64,
    kind: TurnHeaderKind,
    value: &T,
) -> Result<(), ConversationStoreError> {
    let native: Option<String> = connection.query_row(
        "SELECT CASE WHEN typeof(provenance_digest)='text' AND length(CAST(provenance_digest AS BLOB))=64 THEN provenance_digest END FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1",
        [ordinal], |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let native = native.ok_or_else(|| storage("native turn digest unavailable"))?;
    let bytes = rustx_types::observation::bounded::bounded_bytes(
        &CapturedTurnHeader {
            ordinal,
            payload_digest: &native,
            value,
        },
        crate::observation::HEADER_ENCODED_MAX,
    )
    .ok_or_else(|| storage("inherited turn header exceeds bound"))?;
    let witness = turn_header_witness(kind, ordinal, &native, &bytes);
    let sql = match kind {
        TurnHeaderKind::Native => {
            "UPDATE document_revisions SET observation_json=?2,observation_json_witness=?3 WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1"
        }
        TurnHeaderKind::Observed => {
            "UPDATE document_revisions SET observation_turn_display=?2,observation_turn_display_witness=?3 WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1"
        }
    };
    connection
        .execute(sql, params![ordinal, bytes, witness.as_slice()])
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(())
}

type TurnHeaderEvidence = (Option<Vec<u8>>, Option<String>, Option<Vec<u8>>);

pub fn read_turn_header<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    ordinal: i64,
    kind: TurnHeaderKind,
) -> Result<T, ConversationStoreError> {
    let sql = match kind {
        TurnHeaderKind::Native => {
            "SELECT CASE WHEN typeof(observation_json)='blob' AND length(observation_json)<=16384 THEN observation_json END,CASE WHEN typeof(provenance_digest)='text' AND length(CAST(provenance_digest AS BLOB))=64 THEN provenance_digest END,CASE WHEN typeof(observation_json_witness)='blob' AND length(observation_json_witness)=32 THEN observation_json_witness END FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1"
        }
        TurnHeaderKind::Observed => {
            "SELECT CASE WHEN typeof(observation_turn_display)='blob' AND length(observation_turn_display)<=16384 THEN observation_turn_display END,CASE WHEN typeof(provenance_digest)='text' AND length(CAST(provenance_digest AS BLOB))=64 THEN provenance_digest END,CASE WHEN typeof(observation_turn_display_witness)='blob' AND length(observation_turn_display_witness)=32 THEN observation_turn_display_witness END FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1"
        }
    };
    let (bytes, native, witness): TurnHeaderEvidence = connection
        .query_row(sql, [ordinal], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    #[cfg(any(test, feature = "test-hooks"))]
    TURN_HEADER_READ_WORK.with(|work| {
        let (rows, materialized) = work.get();
        let bytes = bytes.as_ref().map_or(0, Vec::len)
            + native.as_ref().map_or(0, String::len)
            + witness.as_ref().map_or(0, Vec::len);
        work.set((rows + 1, materialized + bytes));
    });
    let bytes = bytes.ok_or_else(|| storage("inherited turn header unavailable"))?;
    let native = native.ok_or_else(|| storage("native turn digest unavailable"))?;
    let witness = witness.ok_or_else(|| storage("inherited turn header witness unavailable"))?;
    if !native.bytes().all(|byte| byte.is_ascii_hexdigit())
        || witness != turn_header_witness(kind, ordinal, &native, &bytes)
    {
        return Err(storage("inherited turn header read witness corrupt"));
    }
    let header: CapturedTurnHeader<T> =
        serde_json::from_slice(&bytes).map_err(|_| storage("inherited turn header corrupt"))?;
    if header.ordinal != ordinal || header.payload_digest != native {
        return Err(storage(
            "inherited turn header differs from native provenance",
        ));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    TURN_HEADER_VALIDATIONS.with(|count| count.set(count.get() + 1));
    Ok(header.value)
}

pub fn validate_turn_cursor(
    connection: &Connection,
    cursor: Option<crate::TranscriptCursor>,
) -> Result<(), ConversationStoreError> {
    if let Some(cursor) = cursor {
        let present: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM visible_transcript WHERE position=?1)",
                [cursor.get()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if !present {
            return Err(storage("inherited turn transcript location unavailable"));
        }
    }
    Ok(())
}

fn decode_turn(json: &str) -> Result<TurnReadingProvenance, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    TURN_VALIDATION_COUNTS.with(|counts| {
        let (decoded, members) = counts.get();
        counts.set((decoded + 1, members));
    });
    decode(json, "inherited Turn")
}

pub const TURN_MEMBERS: &str =
    "SELECT message_id FROM conversation_entries WHERE turn_ordinal=?1 ORDER BY message_id";

pub const TURN_LOOKUP: &str = "SELECT l.message_id,l.turn_ordinal,l.response_ordinal,l.membership_digest,p.provenance_ordinal,p.provenance_payload,p.provenance_digest FROM conversation_entries l LEFT JOIN documents d ON d.kind='turn_provenance' AND d.scope_kind='conversation' AND d.owner_id=l.conversation_id AND d.family=0 AND d.key_value=CAST(l.turn_ordinal AS TEXT) LEFT JOIN document_revisions p ON p.document_id=d.id AND p.seq=1 WHERE l.message_id=?1 AND l.message_ordinal<=(SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL) AND json_extract(l.message_json,'$.role')='assistant'";
pub const RESPONSE_LOOKUP: &str = "SELECT l.message_id,l.turn_ordinal,l.response_ordinal,l.membership_digest,p.provenance_ordinal,p.provenance_payload,p.provenance_digest FROM conversation_entries l LEFT JOIN documents d ON d.kind='response_provenance' AND d.scope_kind='conversation' AND d.owner_id=l.conversation_id AND d.family=0 AND d.key_value=CAST(l.response_ordinal AS TEXT) LEFT JOIN document_revisions p ON p.document_id=d.id AND p.seq=1 WHERE l.message_id=?1 AND l.message_ordinal<=(SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL) AND json_extract(l.message_json,'$.role')='assistant'";

fn digest(value: &str) -> String {
    use std::fmt::Write as _;
    let mut digest = String::new();
    for byte in Sha256::digest(value.as_bytes()) {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}
fn membership_digest(id: &str, turn: Option<i64>, response: Option<i64>) -> String {
    use std::fmt::Write as _;
    let mut hash = Sha256::new();
    hash.update(b"rustx-inherited-member\n");
    hash.update(id.as_bytes());
    hash.update(format!("\n{turn:?}\n{response:?}").as_bytes());
    let mut result = String::with_capacity(64);
    for byte in hash.finalize() {
        let _ = write!(result, "{byte:02x}");
    }
    result
}
fn payload_digest(kind: &str, ordinal: i64, payload: &str) -> String {
    digest(&format!("rustx-inherited-{kind}\n{ordinal}\n{payload}"))
}

#[must_use]
pub fn counts_digest(history: &str, turns: i64, responses: i64) -> String {
    digest(&format!(
        "rustx-inherited-counts\n{history}\n{turns}\n{responses}"
    ))
}

fn count(connection: &Connection, kind: &str) -> Result<i64, ConversationStoreError> {
    let Some(seed) = super::canonical::read_seed(connection)? else {
        return Ok(0);
    };
    if seed.turns < 0
        || seed.responses < 0
        || seed.provenance_digest != counts_digest(&seed.history_digest, seed.turns, seed.responses)
    {
        return Err(storage("inconsistent immutable provenance metadata"));
    }
    Ok(if kind == "turn" {
        seed.turns
    } else {
        seed.responses
    })
}

/// Native immutable count/digest and the two indexed endpoint witnesses only.
/// Interior rows and members are checked when selected, never enumerated here.
pub fn turn_header_count(connection: &Connection) -> Result<i64, ConversationStoreError> {
    let total = count(connection, "turn")?;
    let first: Option<i64> = connection
        .query_row(
            "SELECT provenance_ordinal FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() ORDER BY provenance_ordinal LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let last: Option<i64> = connection
        .query_row(
            "SELECT provenance_ordinal FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() ORDER BY provenance_ordinal DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if (total == 0 && (first.is_some() || last.is_some()))
        || (total > 0 && (first != Some(0) || last != Some(total - 1)))
    {
        return Err(storage("inherited turn endpoints differ from native count"));
    }
    Ok(total)
}

pub fn turn_count(connection: &Connection) -> Result<i64, ConversationStoreError> {
    read_inherited_occupancy(connection)?;
    count(connection, "turn")
}

#[derive(serde::Serialize)]
struct Record<'a> {
    provenance_ordinal: i64,
    payload: &'a serde_json::value::RawValue,
    digest: String,
    closing_ledger_position: Option<u64>,
}

fn persist_provenance(
    transaction: &Transaction<'_>,
    scope: &str,
    kind: &str,
    ordinal: i64,
    payload: &str,
    closing: Option<u64>,
) -> Result<(), ConversationStoreError> {
    let payload_value: &serde_json::value::RawValue =
        serde_json::from_str(payload).map_err(|error| storage(error.to_string()))?;
    let content = encode(
        &Record {
            provenance_ordinal: ordinal,
            payload: payload_value,
            digest: payload_digest(kind, ordinal, payload),
            closing_ledger_position: closing,
        },
        "inherited provenance",
    )?;
    crate::records::documents::create_document_base(
        transaction,
        scope,
        &format!("{kind}_provenance"),
        &ordinal.to_string(),
        None,
        &content,
    )?;
    Ok(())
}

pub fn persist(
    connection: &Transaction<'_>,
    seed: &LineageSeed,
) -> Result<(), ConversationStoreError> {
    let scope: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut membership = BTreeMap::new();
    for message in seed.canonical() {
        if let MessageBlock::Assistant(message) = message {
            membership.insert(message.id.clone(), (None, None));
        }
    }
    for (ordinal, turn) in seed.turns().iter().enumerate() {
        let ordinal = seq_to_i64(ordinal as u64)?;
        let payload = encode(turn, "inherited turn")?;
        let display = TurnReadingProvenance {
            id: turn.id.clone(),
            process_message_ids: Vec::new(),
            preceding_message_id: turn.preceding_message_id.clone(),
            prompt_message_id: turn.prompt_message_id.clone(),
            outcome: turn.outcome.clone(),
            started_at: turn.started_at,
            ended_at: turn.ended_at,
            execution: None,
        };
        persist_provenance(connection, &scope, "turn", ordinal, &payload, None)?;
        let _ = super::optional_display_layout(connection, || {
            connection
                .execute(
                    "UPDATE document_revisions SET display_provenance=?2 WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1",
                    params![ordinal, display_bytes(&display)?],
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            Ok(())
        })?;
        for id in &turn.process_message_ids {
            let owner = membership
                .get_mut(id)
                .ok_or_else(|| storage("unknown inherited Turn member"))?;
            if owner.0.replace(ordinal).is_some() {
                return Err(storage("duplicate inherited Turn membership"));
            }
        }
    }
    for (ordinal, response) in seed.completed_responses().iter().enumerate() {
        let ordinal = seq_to_i64(ordinal as u64)?;
        let payload = encode(response, "inherited response")?;
        let closing_position: u64 = connection
            .query_row_cached(
                "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                [response.closing_message_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        persist_provenance(
            connection,
            &scope,
            "response",
            ordinal,
            &payload,
            Some(closing_position),
        )?;
        let _ = super::optional_display_layout(connection, || {
            let display = response_header(connection, ordinal, response)?;
            connection.execute("UPDATE document_revisions SET display_provenance=?2 WHERE kind IN ('turn_provenance','response_provenance') AND kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1",params![ordinal,display_bytes(&display)?]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            Ok(())
        })?;
        for id in &response.process_message_ids {
            let owner = membership
                .get_mut(id)
                .ok_or_else(|| storage("unknown inherited Response member"))?;
            if owner.1.replace(ordinal).is_some() {
                return Err(storage("duplicate inherited Response membership"));
            }
        }
    }
    for (id, (turn, response)) in membership {
        let position: i64 = connection
            .query_row_cached(
                "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                [id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let original_digest = membership_digest(id.as_str(), turn, response);
        connection.execute("UPDATE entries SET record=json_set(record,'$.inherited',json_object('turn',?2,'response',?3,'digest',?4)) WHERE conversation_id=rustx_conversation_row() AND message_id=?1", params![id.as_str(),turn,response,original_digest]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let _ = super::optional_display_layout(connection, || {
            super::observation_membership::member(
                connection,
                u64::try_from(position).map_err(|_| storage("negative native member position"))?,
                &id,
                turn,
                response,
                &original_digest,
            )
        })?;
    }
    Ok(())
}

fn verify_members(
    connection: &Connection,
    kind: &str,
    ordinal: i64,
    members: &[MessageId],
) -> Result<(), ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    if kind == "turn" {
        TURN_VALIDATION_COUNTS.with(|counts| {
            let (decoded, members) = counts.get();
            counts.set((decoded, members + 1));
        });
    }
    let mut seen = BTreeSet::new();
    let mut statement = connection.prepare_cached("SELECT l.turn_ordinal,l.response_ordinal,l.membership_digest FROM conversation_entries l WHERE l.message_id=?1 AND json_extract(l.message_json,'$.role')='assistant' AND l.message_ordinal<=(SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL)").map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    for id in members {
        let (turn, response, hash): (Option<i64>, Option<i64>, String) = statement
            .query_row([id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("inherited membership: {error}"))
            })?;
        if !seen.insert(id)
            || hash != membership_digest(id.as_str(), turn, response)
            || (if kind == "turn" { turn } else { response }) != Some(ordinal)
        {
            return Err(storage("inconsistent inherited membership"));
        }
    }
    if kind == "turn" {
        let assigned = connection
            .prepare_cached(TURN_MEMBERS)
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .query_map([ordinal], |row| row.get::<_, String>(0))
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .collect::<Result<BTreeSet<_>, _>>()
            .map_err(|error| storage(error.to_string()))?;
        let declared = seen.iter().map(|id| id.as_str().to_owned()).collect();
        if assigned != declared {
            return Err(storage("incomplete inherited Turn membership"));
        }
    }
    Ok(())
}

fn validated_turn(
    connection: &Connection,
    ordinal: i64,
    json: &str,
) -> Result<TurnReadingProvenance, ConversationStoreError> {
    let turn = decode_turn(json)?;
    verify_members(connection, "turn", ordinal, &turn.process_message_ids)?;
    for (id, prompt) in [
        (&turn.preceding_message_id, false),
        (&turn.prompt_message_id, true),
    ] {
        if let Some(id) = id {
            let role:Option<String>=connection.query_row("SELECT json_extract(message_json,'$.role') FROM conversation_entries WHERE message_id=?1 AND message_ordinal<=(SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL)",[id.as_str()],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            if role.is_none() || (prompt && role.as_deref() != Some("user")) {
                return Err(storage("invalid inherited Turn canonical anchor"));
            }
        }
    }
    if turn.process_message_ids.is_empty() {
        use crate::reading::InheritedTurnOutcome;
        let anchor:Option<i64>=connection.query_row("SELECT position FROM conversation_entries WHERE transcript_kind='inherited_turn' AND CAST(record->>'$.provenance_id' AS TEXT)=?1",[ordinal.to_string()],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if matches!(
            turn.outcome,
            InheritedTurnOutcome::Completed | InheritedTurnOutcome::IncompleteAtCut
        ) || anchor.is_none()
        {
            return Err(storage("invalid terminal-only inherited Turn"));
        }
    }
    if let Some(reading) = turn
        .execution
        .as_ref()
        .and_then(|execution| execution.occupancy.as_ref())
    {
        reading
            .validate()
            .map_err(|message| ConversationStoreError::InvalidReference(message.into()))?;
    }
    Ok(turn)
}

fn selected(
    connection: &Connection,
    messages: &[MessageId],
    kind: &str,
) -> Result<BTreeMap<i64, (String, BTreeSet<MessageId>)>, ConversationStoreError> {
    read_inherited_occupancy(connection)?;
    let expected = count(connection, kind)?;
    let mut statement = connection
        .prepare_cached(if kind == "turn" {
            TURN_LOOKUP
        } else {
            RESPONSE_LOOKUP
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut records = BTreeMap::new();
    for id in messages.iter().collect::<BTreeSet<_>>() {
        let row = statement
            .query_row([id.as_str()], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let Some((member, turn, response, hash, ordinal, payload, payload_hash)) = row else {
            continue;
        };
        if member.as_deref() != Some(id.as_str())
            || hash.as_deref() != Some(membership_digest(id.as_str(), turn, response).as_str())
        {
            return Err(storage("missing or inconsistent inherited membership"));
        }
        let owner = if kind == "turn" { turn } else { response };
        match (owner, ordinal, payload, payload_hash) {
            (None, None, None, None) => {}
            (Some(owner), Some(ordinal), Some(payload), Some(hash))
                if owner == ordinal
                    && ordinal >= 0
                    && ordinal < expected
                    && hash == payload_digest(kind, ordinal, &payload) =>
            {
                records
                    .entry(ordinal)
                    .or_insert_with(|| (payload, BTreeSet::new()))
                    .1
                    .insert(id.clone());
            }
            _ => return Err(storage("missing or corrupt inherited provenance")),
        }
    }
    Ok(records)
}

pub fn selected_turns(
    connection: &Connection,
    messages: &[MessageId],
) -> Result<Vec<TurnReadingProvenance>, ConversationStoreError> {
    selected(connection, messages, "turn")?
        .into_iter()
        .map(|(ordinal, (json, selected_members))| {
            let turn = validated_turn(connection, ordinal, &json)?;
            if !selected_members
                .iter()
                .all(|id| turn.process_message_ids.contains(id))
            {
                return Err(storage("selected inherited Turn does not own the message"));
            }
            Ok(turn)
        })
        .collect()
}
pub fn selected_responses(
    connection: &Connection,
    messages: &[MessageId],
) -> Result<Vec<CompletedResponseProvenance>, ConversationStoreError> {
    selected(connection, messages, "response")?
        .into_iter()
        .map(|(ordinal, (json, selected_members))| {
            let response: CompletedResponseProvenance = decode(&json, "inherited response")?;
            verify_members(
                connection,
                "response",
                ordinal,
                &response.process_message_ids,
            )?;
            if !response
                .process_message_ids
                .contains(&response.closing_message_id)
                || !selected_members
                    .iter()
                    .all(|id| response.process_message_ids.contains(id))
            {
                return Err(storage("invalid selected inherited Response membership"));
            }
            Ok(response)
        })
        .collect()
}

fn all(connection: &Connection, kind: &str) -> Result<Vec<(i64, String)>, ConversationStoreError> {
    read_inherited_occupancy(connection)?;
    let expected = count(connection, kind)?;
    let sql = if kind == "turn" {
        "SELECT provenance_ordinal,provenance_payload,provenance_digest FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() ORDER BY provenance_ordinal"
    } else {
        "SELECT provenance_ordinal,provenance_payload,provenance_digest FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='response_provenance' AND scope=rustx_conversation_row() ORDER BY provenance_ordinal"
    };
    let rows = connection
        .prepare(sql)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    if expected != seq_to_i64(rows.len() as u64)? {
        return Err(storage("missing inherited provenance records"));
    }
    rows.into_iter()
        .enumerate()
        .map(|(index, (ordinal, payload, hash))| {
            if ordinal != seq_to_i64(index as u64)?
                || hash != payload_digest(kind, ordinal, &payload)
            {
                return Err(storage("corrupt inherited provenance ordering or payload"));
            }
            Ok((ordinal, payload))
        })
        .collect()
}
pub fn turns(
    connection: &Connection,
) -> Result<Vec<TurnReadingProvenance>, ConversationStoreError> {
    all(connection, "turn")?
        .into_iter()
        .map(|(ordinal, json)| validated_turn(connection, ordinal, &json))
        .collect()
}
pub fn responses(
    connection: &Connection,
) -> Result<Vec<CompletedResponseProvenance>, ConversationStoreError> {
    all(connection, "response")?
        .into_iter()
        .map(|(ordinal, json)| {
            let response: CompletedResponseProvenance = decode(&json, "inherited response")?;
            if !response
                .process_message_ids
                .contains(&response.closing_message_id)
            {
                return Err(storage("invalid inherited Response anchor"));
            }
            verify_members(
                connection,
                "response",
                ordinal,
                &response.process_message_ids,
            )?;
            Ok(response)
        })
        .collect()
}

pub fn turn_at(
    connection: &Connection,
    ordinal: i64,
) -> Result<TurnReadingProvenance, ConversationStoreError> {
    let expected = turn_count(connection)?;
    if ordinal < 0 || ordinal >= expected {
        return Err(storage("inherited Turn ordinal outside bootstrap"));
    }
    let (json, hash): (String, String) = connection
        .query_row(
            "SELECT provenance_payload,provenance_digest FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='turn_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1",
            [ordinal],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if hash != payload_digest("turn", ordinal, &json) {
        return Err(storage("corrupt inherited Turn payload"));
    }
    validated_turn(connection, ordinal, &json)
}

pub fn verify_seed_membership(
    connection: &Connection,
    seed: &LineageSeed,
) -> Result<(), ConversationStoreError> {
    let mut expected = BTreeMap::new();
    for message in seed.canonical() {
        if let MessageBlock::Assistant(message) = message {
            expected.insert(message.id.to_string(), (None, None));
        }
    }
    for (ordinal, turn) in seed.turns().iter().enumerate() {
        for id in &turn.process_message_ids {
            expected
                .get_mut(id.as_str())
                .ok_or_else(|| storage("unknown inherited Turn member"))?
                .0 = Some(seq_to_i64(ordinal as u64)?);
        }
    }
    for (ordinal, response) in seed.completed_responses().iter().enumerate() {
        for id in &response.process_message_ids {
            expected
                .get_mut(id.as_str())
                .ok_or_else(|| storage("unknown inherited Response member"))?
                .1 = Some(seq_to_i64(ordinal as u64)?);
        }
    }
    let actual = connection
        .prepare_cached(
            "SELECT message_id,turn_ordinal,response_ordinal,membership_digest
             FROM entries INDEXED BY entries_inherited_membership
             WHERE conversation_id=rustx_conversation_row()
               AND membership_digest IS NOT NULL",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    if actual.len() != expected.len() {
        return Err(storage("missing inherited membership"));
    }
    for (id, turn, response, hash) in actual {
        if expected.get(&id) != Some(&(turn, response))
            || hash != membership_digest(&id, turn, response)
        {
            return Err(storage("mismatched inherited membership"));
        }
    }
    Ok(())
}

fn display_bytes(value: &impl serde::Serialize) -> Result<Vec<u8>, ConversationStoreError> {
    rustx_types::observation::bounded::bounded_bytes(value, crate::observation::HEADER_ENCODED_MAX)
        .ok_or_else(|| storage("inherited native display header exceeds bound"))
}
pub(super) fn response_header(
    connection: &Connection,
    ordinal: i64,
    response: &CompletedResponseProvenance,
) -> Result<crate::observation::InheritedResponseHeader, ConversationStoreError> {
    let ordinal = u64::try_from(ordinal).map_err(|_| storage("negative inherited ordinal"))?;
    let (response, models_total, models_next_offset) =
        response_summary(connection, response, || Ok(ordinal))?;
    Ok(crate::observation::InheritedResponseHeader {
        ordinal,
        response,
        models_total,
        models_next_offset,
    })
}

pub(super) fn response_summary(
    connection: &Connection,
    response: &CompletedResponseProvenance,
    ordinal: impl FnOnce() -> Result<u64, ConversationStoreError>,
) -> Result<
    (
        crate::observation::InheritedResponseSummary,
        u64,
        Option<u64>,
    ),
    ConversationStoreError,
> {
    let mut models = Vec::new();
    for (index, model) in response.models.iter().enumerate() {
        let encoded_bytes = super::observation_request_summary::serialized_bytes(model)?;
        if index == models.len()
            && index < crate::observation::HEADER_PAGE_MAX
            && encoded_bytes <= 1024
            && models.iter().map(String::len).sum::<usize>()
                + usize::try_from(encoded_bytes).unwrap_or(usize::MAX)
                <= 12288
        {
            models.push(model.clone());
        }
    }
    let models_total = response.models.len() as u64;
    let models_next_offset = ((models.len() as u64) < models_total).then_some(models.len() as u64);
    Ok((
        crate::observation::InheritedResponseSummary {
            process_message_ids: Vec::new(),
            closing_message_id: (response.closing_message_id.as_str().len() <= 256)
                .then(|| response.closing_message_id.clone()),
            closing_ledger_position: connection
                .query_row_cached(
                    "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                    [response.closing_message_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?,
            retry_message_id: response
                .retry_message_id
                .as_ref()
                .filter(|id| id.as_str().len() <= 256)
                .cloned(),
            retry_ledger_position: response
                .retry_message_id
                .as_ref()
                .map(|id| {
                    connection
                        .query_row_cached(
                            "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                            [id.as_str()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
                })
                .transpose()?
                .flatten(),
            origin: crate::observation::InheritedResponseOrigin {
                conversation_id: response.origin.conversation_id.clone(),
                attempt_id: (response.origin.attempt_id.as_str().len() <= 512)
                    .then(|| response.origin.attempt_id.clone()),
                attempt_id_source: if response.origin.attempt_id.as_str().len() > 512 {
                    Some(if super::forks::is_fork(connection)? {
                        let ordinal = ordinal()?;
                        crate::observation::turn::AttemptIdentitySource::Inherited {
                            kind: crate::observation::turn::InheritedAttemptIdentityKind::Response,
                            ordinal,
                            domain: format!("transcript.responses.{ordinal}.identity"),
                            encoded_bytes: super::observation_request_summary::serialized_bytes(
                                &response.origin.attempt_id,
                            )?,
                        }
                    } else {
                        super::observation_identity::response_owner(
                            connection,
                            &response.origin.conversation_id,
                            &response.origin.attempt_id,
                        )?
                    })
                } else {
                    None
                },
                closing_message_id: (response.origin.closing_message_id.as_str().len() <= 256)
                    .then(|| response.origin.closing_message_id.clone()),
            },
            completed_at: response.completed_at,
            usage: response.usage.clone(),
            timing: response.timing.clone(),
            models,
        },
        models_total,
        models_next_offset,
    ))
}

#[cfg(any(test, feature = "test-hooks"))]
type DisplayMembershipRow = (
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);
/// Exact immutable membership selects finite display layouts; it never parses
/// either the full canonical Message or the full lineage payload during reads.
#[cfg(any(test, feature = "test-hooks"))]
pub fn observation_native_oracle(
    connection: &Connection,
    messages: &[MessageId],
) -> Result<crate::observation::InheritedObservation, ConversationStoreError> {
    if messages.len() > crate::observation::HEADER_PAGE_MAX {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let mut turns: BTreeMap<i64, TurnReadingProvenance> = BTreeMap::new();
    let mut responses: BTreeMap<i64, crate::observation::InheritedResponseHeader> = BTreeMap::new();
    let mut statement=connection.prepare_cached("SELECT l.turn_ordinal,l.response_ordinal,l.membership_digest,t.display_provenance,r.display_provenance FROM conversation_entries l LEFT JOIN document_revisions t ON t.scope=l.conversation_id AND t.kind='turn_provenance' AND t.key=CAST(l.turn_ordinal AS TEXT) LEFT JOIN document_revisions r ON r.scope=l.conversation_id AND r.kind='response_provenance' AND r.key=CAST(l.response_ordinal AS TEXT) WHERE l.message_id=?1 AND json_extract(l.header_json,'$.role')='assistant' AND l.message_ordinal<=(SELECT (record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL)").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    for id in messages.iter().collect::<BTreeSet<_>>() {
        let row: Option<DisplayMembershipRow> = statement
            .query_row([id.as_str()], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let Some((turn, response, hash, turn_bytes, response_bytes)) = row else {
            continue;
        };
        if hash.as_deref() != Some(membership_digest(id.as_str(), turn, response).as_str()) {
            return Err(storage("inconsistent inherited display membership"));
        }
        if let Some(ordinal) = turn {
            if let std::collections::btree_map::Entry::Vacant(entry) = turns.entry(ordinal) {
                let bytes =
                    turn_bytes.ok_or_else(|| storage("missing inherited Turn display header"))?;
                entry.insert(
                    serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?,
                );
            }
            turns
                .get_mut(&ordinal)
                .expect("inserted native Turn")
                .process_message_ids
                .push(id.clone());
        }
        if let Some(ordinal) = response {
            if let std::collections::btree_map::Entry::Vacant(entry) = responses.entry(ordinal) {
                let bytes = response_bytes
                    .ok_or_else(|| storage("missing inherited response display header"))?;
                entry.insert(
                    serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?,
                );
            }
            responses
                .get_mut(&ordinal)
                .expect("inserted native response")
                .response
                .process_message_ids
                .push(id.clone());
        }
    }
    Ok(crate::observation::InheritedObservation {
        turns: turns.into_values().collect(),
        responses: responses.into_values().collect(),
    })
}
fn original_response(
    connection: &Connection,
    ordinal: u64,
) -> Result<CompletedResponseProvenance, ConversationStoreError> {
    let (json, hash): (String, String) = connection
        .query_row_cached(
            "SELECT provenance_payload,provenance_digest FROM document_revisions WHERE kind IN ('turn_provenance','response_provenance') AND kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1",
            [ordinal],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if hash != payload_digest("response", seq_to_i64(ordinal)?, &json) {
        return Err(storage("corrupt inherited Response payload"));
    }
    decode(&json, "inherited response")
}
pub fn observation_models(
    connection: &Connection,
    ordinal: u64,
    offset: u64,
    limit: usize,
) -> Result<crate::observation::InheritedModelPage, ConversationStoreError> {
    use crate::observation::{HEADER_PAGE_MAX, InheritedModelName, InheritedModelPage};
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let response = original_response(connection, ordinal)?;
    let total = response.models.len() as u64;
    if offset > total {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let mut names = Vec::with_capacity(limit);
    for (index, model) in (offset..).zip(
        response
            .models
            .into_iter()
            .skip(usize::try_from(offset).map_err(|_| ConversationStoreError::InvalidContentRange)?)
            .take(limit),
    ) {
        let encoded_bytes = super::observation_request_summary::serialized_bytes(&model)?;
        names.push(InheritedModelName {
            ordinal: index,
            encoded_bytes,
            value: (encoded_bytes <= 1024).then_some(model),
        });
    }
    let next = offset
        .checked_add(names.len() as u64)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    if next == offset && next < total {
        return Err(storage("inherited model page cannot advance"));
    }
    Ok(InheritedModelPage {
        total,
        offset,
        names,
        next_offset: (next < total).then_some(next),
    })
}
pub fn observation_model_read(
    connection: &Connection,
    ordinal: u64,
    model: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let response = original_response(connection, ordinal)?;
    let model = response
        .models
        .get(usize::try_from(model).map_err(|_| ConversationStoreError::InvalidContentRange)?)
        .ok_or(ConversationStoreError::InvalidContentRange)?;
    super::content::value_chunk(&super::content::structural_json(model)?, offset, max_bytes)
}
