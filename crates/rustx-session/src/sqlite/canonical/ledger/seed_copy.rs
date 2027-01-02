use super::{
    MessageBlock, MessageRecord, StoreError, Transaction, TranscriptCursor, encode, observation,
    pending_message_exists, seq_to_i64, storage, transcript_visible_message,
};
use crate::LineageSeed;
use crate::sqlite::{content::pages, optional_display_layout, provenance};
use rusqlite::types::Value;
use rustx_identity::MessageId;
use rustx_transcript::message::types::{InboundKind, UserSource};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const INSERT_LEDGER: &str = "
    INSERT INTO entries(id,context,kind,at,record,
        message_ordinal,message_id,message_object,message_role,
        input_text,ordinary_human,complete_input,todo_publication,
        transcript_kind,transcript_rank,observation_identity_digest)
    SELECT ?2+rowid,value->>'$.context',value->>'$.kind',?3,value->>'$.record',
        value->>'$.message_ordinal',value->>'$.message_id',coalesce(value->>'$.message_object',0),value->>'$.message_role',
        value->>'$.input_text',coalesce(value->>'$.ordinary_human',0),
        value->>'$.complete_input',coalesce(value->>'$.todo_publication',0),
        value->>'$.transcript_kind',value->>'$.transcript_rank',unhex(value->>'$.identity')
    FROM rarray(?1) ORDER BY rowid";

#[derive(serde::Serialize)]
struct Entry {
    context: u8,
    kind: &'static str,
    record: String,
    message_ordinal: i64,
    message_id: String,
    message_object: i64,
    message_role: i64,
    ordinary_human: bool,
    todo_publication: bool,
    activity_seconds: Option<i64>,
    activity_nanos: Option<u32>,
    input_text: Option<String>,
    complete_input: Option<bool>,
    transcript_kind: Option<&'static str>,
    transcript_rank: Option<u64>,
    identity: String,
}

#[derive(Default)]
struct ToolHistory<'a> {
    calls: BTreeMap<(&'a MessageId, u32), (usize, &'a rustx_transcript::tools::types::ToolCall)>,
}

impl<'a> ToolHistory<'a> {
    fn keep(&mut self, ordinal: usize, message: &'a MessageBlock) -> Result<(), StoreError> {
        match message {
            MessageBlock::Assistant(assistant) => {
                let mut ids = BTreeSet::new();
                for (block, call) in super::super::tools::calls(assistant) {
                    if !ids.insert(&call.id) {
                        return Err(StoreError::InvalidReference(format!(
                            "Assistant contains duplicate Tool call {}",
                            call.id
                        )));
                    }
                    let block =
                        u32::try_from(block).map_err(|_| storage("Tool block index overflow"))?;
                    self.calls.insert((&assistant.id, block), (ordinal, call));
                }
            }
            MessageBlock::Tool(result) => {
                let owner = &result.occurrence;
                if !matches!(
                    self.calls.remove(&(&owner.assistant_message_id, owner.block_index.get())),
                    Some((_, call)) if call.id == result.tool_call_id && call.tool_id == result.tool_id
                ) {
                    return Err(StoreError::InvalidReference(
                        "tool result does not name a matching canonical Assistant call".into(),
                    ));
                }
            }
            MessageBlock::User(_) => {}
        }
        Ok(())
    }
}

fn entry(
    message: &MessageBlock,
    ordinal: usize,
    adopted: Option<usize>,
    seed: &LineageSeed,
    member: Option<&provenance::Member<'_>>,
    last_activity: &mut Option<(i64, u32)>,
    rank: &mut u64,
) -> Result<Entry, StoreError> {
    let user = match message {
        MessageBlock::User(user) if user.kind == InboundKind::Message => Some(user),
        _ => None,
    };
    let (input_text, complete_input) = super::super::first_human::input_text(user);
    let ordinary_human = user.is_some_and(|user| user.source == UserSource::Human);
    let activity = user
        .filter(|_| ordinary_human)
        .and_then(|user| user.timestamp);
    let maximum = activity.map(|time| {
        let current = (time.timestamp(), time.timestamp_subsec_nanos());
        let maximum = last_activity.unwrap_or(current).max(current);
        *last_activity = Some(maximum);
        maximum
    });
    let visible = transcript_visible_message(message);
    let transcript_rank = visible.then(|| {
        *rank += 1;
        *rank
    });
    let identity = crate::sqlite::observation_membership::identity(message.id());
    Ok(Entry {
        context: if visible { 1 } else { 2 },
        kind: "message",
        message_ordinal: seq_to_i64(ordinal as u64)?,
        message_id: message.id().as_str().to_owned(),
        message_object: 1,
        message_role: crate::sqlite::event_insert::message_role(message),
        record: encode(
            &MessageRecord {
                id: message.id(),
                message_ordinal: seq_to_i64(ordinal as u64)?,
                inherited_adoption: adopted,
                message,
                tool_result: None,
                child_report: seed.child_reports().get(&ordinal),
                code_mode_store: seed
                    .code_mode_history()
                    .0
                    .get(&ordinal)
                    .map(|json| crate::sqlite::decode(json, "copied Code Mode snapshot"))
                    .transpose()?
                    .as_ref(),
                producing_request_id: None,
                inherited: member,
                raw_tool_arguments: member.map(|m| &m.raw).filter(|raw| !raw.is_empty()),
            },
            "copied canonical entry",
        )?,
        ordinary_human,
        activity_seconds: maximum.map(|value| value.0),
        activity_nanos: maximum.map(|value| value.1),
        input_text,
        complete_input,
        todo_publication: rustx_transcript::tools::todo::is_publication(message),
        transcript_kind: visible.then_some("message"),
        transcript_rank,
        identity: format!(
            "{:x}",
            sha2::digest::generic_array::GenericArray::from(identity)
        ),
    })
}

fn terminals(
    rows: &mut Vec<Value>,
    ordinals: Option<&Vec<usize>>,
    rank: &mut u64,
    leading: bool,
) -> Result<(), StoreError> {
    for ordinal in ordinals.into_iter().flatten() {
        *rank += 1;
        rows.push(Value::Text(encode(
            &serde_json::json!({
                "context": 0,
                "kind": "inherited_turn",
                "record": serde_json::json!({"provenance_id": ordinal.to_string()}).to_string(),
                "transcript_kind": "inherited_turn",
                "transcript_rank": *rank,
                "branch_excluded": leading.then_some(*rank),
            }),
            "copied terminal entry",
        )?));
    }
    Ok(())
}

fn copy_member(
    transaction: &Transaction<'_>,
    id: &MessageId,
    member: &provenance::Member<'_>,
) -> Result<(), StoreError> {
    for (&block, raw) in &member.raw {
        pages::store(
            transaction,
            &pages::raw_key(member.position, block),
            raw.as_bytes(),
        )?;
    }
    let _ = optional_display_layout(transaction, || {
        crate::sqlite::observation_membership::member(
            transaction,
            member.position,
            id,
            member.turn,
            member.response,
            &member.digest,
        )
    })?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub(in crate::sqlite::canonical) fn copy(
    transaction: &Transaction<'_>,
    conversation: &rustx_identity::ConversationId,
    seed: &LineageSeed,
    members: &provenance::Members<'_>,
) -> Result<(), StoreError> {
    let (base, mut rank, queued): (u64, u64, bool) = transaction.query_row(
        concat!("SELECT coalesce((SELECT max(id) FROM entries),0),
            coalesce((SELECT transcript_rank FROM visible_transcript ORDER BY position DESC LIMIT 1),0),
            EXISTS(SELECT 1 FROM submissions WHERE ", crate::sqlite::inbox::queued!(), ")"), [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|error| storage(format!("read copy frontier: {error}")))?;
    let mut terminal_ordinals = BTreeMap::<Option<&MessageId>, Vec<usize>>::new();
    for (index, turn) in seed.turns().iter().enumerate() {
        if turn.process_message_ids.is_empty() {
            terminal_ordinals
                .entry(turn.preceding_message_id.as_ref())
                .or_default()
                .push(index);
        }
    }
    let mut rows = Vec::new();
    let mut descriptors = Vec::new();
    let mut last_activity = None;
    let mut tools = ToolHistory::default();
    let mut batches = seed.adopted_batches().iter().peekable();
    terminals(&mut rows, terminal_ordinals.get(&None), &mut rank, true)?;
    for (index, message) in seed.canonical().iter().enumerate() {
        if queued && pending_message_exists(transaction, message.id())? {
            return Err(StoreError::DuplicateMessageId(message.id().clone()));
        }
        let ordinal = index + 1;
        tools.keep(ordinal, message)?;
        let adopted = batches
            .peek()
            .filter(|batch| batch.contains(&ordinal))
            .and_then(|batch| (*batch.start() < ordinal).then_some(*batch.start()));
        batches.next_if(|batch| *batch.end() == ordinal);
        let member = members.get(message.id());
        let entry = entry(
            message,
            ordinal,
            adopted,
            seed,
            member,
            &mut last_activity,
            &mut rank,
        )?;
        let position = base
            .checked_add(rows.len() as u64 + 1)
            .ok_or_else(|| storage("copied entry position exhausted"))?;
        descriptors.push((
            entry.record.len(),
            message,
            member,
            entry
                .transcript_rank
                .map(|_| TranscriptCursor::new(position)),
        ));
        rows.push(Value::Text(encode(&entry, "copied ledger entry")?));
        terminals(
            &mut rows,
            terminal_ordinals.get(&Some(message.id())),
            &mut rank,
            false,
        )?;
    }
    if !rows.is_empty() {
        rusqlite::vtab::array::load_module(transaction)
            .map_err(|error| storage(format!("bind copied ledger: {error}")))?;
        let side_rows = rows.clone();
        transaction
            .execute(
                INSERT_LEDGER,
                rusqlite::params![Rc::new(rows), base, chrono::Utc::now().timestamp_millis()],
            )
            .map_err(|error| storage(format!("copy frozen ledger: {error}")))?;
        for (idx, value) in side_rows.iter().enumerate() {
            let Value::Text(json) = value else { continue };
            let parsed: serde_json::Value =
                serde_json::from_str(json).map_err(|e| storage(e.to_string()))?;
            let entry_id = base + idx as u64 + 1;
            let ord = parsed.get("message_ordinal").and_then(serde_json::Value::as_i64);
            let tk = parsed.get("transcript_kind").and_then(serde_json::Value::as_str);
            if let Some(ordinal) = ord {
                let oh = parsed.get("ordinary_human").and_then(serde_json::Value::as_bool).unwrap_or(false);
                let ci = parsed.get("complete_input").and_then(serde_json::Value::as_bool);
                let asec = parsed.get("activity_seconds").and_then(serde_json::Value::as_i64);
                let ananos = parsed.get("activity_nanos").and_then(serde_json::Value::as_i64);
                if oh || ci.is_some() || asec.is_some() {
                    transaction
                        .execute(
                            "INSERT INTO human_marks(conversation_id,message_ordinal,ordinary_human,complete_input,activity_max_seconds,activity_max_nanos)
                             VALUES(rustx_conversation_row(),?1,?2,?3,?4,?5)",
                            rusqlite::params![ordinal, oh, ci, asec, ananos],
                        )
                        .map_err(|e| storage(e.to_string()))?;
                }
                if parsed.get("todo_publication").and_then(serde_json::Value::as_bool).unwrap_or(false) {
                    transaction
                        .execute(
                            "INSERT INTO todo_marks(conversation_id,message_ordinal) VALUES(rustx_conversation_row(),?1)",
                            [ordinal],
                        )
                        .map_err(|e| storage(e.to_string()))?;
                }
                if let Some(record_val) = parsed
                    .get("record")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                {
                    if record_val.get("code_mode_store").is_some_and(|c| !c.is_null()) {
                        transaction
                            .execute(
                                "INSERT INTO code_mode_stores(conversation_id,message_ordinal) VALUES(rustx_conversation_row(),?1)",
                                [ordinal],
                            )
                            .map_err(|e| storage(e.to_string()))?;
                    }
                    if let Some(msg) = record_val.get("message") {
                        let role = msg.get("role").and_then(serde_json::Value::as_str);
                        if role == Some("tool")
                            && let (Some(owner), Some(block)) = (
                                msg.pointer("/occurrence/assistant_message_id").and_then(serde_json::Value::as_str),
                                msg.pointer("/occurrence/block_index").and_then(serde_json::Value::as_i64),
                            )
                        {
                            transaction
                                .execute(
                                    "INSERT INTO tool_results(conversation_id,assistant_message_id,block_index,entry_id)
                                     VALUES(rustx_conversation_row(),?1,?2,?3)",
                                    rusqlite::params![owner, block, entry_id],
                                )
                                .map_err(|e| storage(format!("copy tool_results: {e}")))?;
                        } else if role == Some("assistant")
                            && !msg.get("aborted").and_then(serde_json::Value::as_bool).unwrap_or(false)
                            && let (Some(msg_id), Some(content)) = (
                                parsed.get("message_id").and_then(serde_json::Value::as_str),
                                msg.get("content").and_then(serde_json::Value::as_array),
                            )
                        {
                            for block in content {
                                if block.get("type").and_then(serde_json::Value::as_str) == Some("tool_call")
                                    && let Some(call_id) = block.get("id").and_then(serde_json::Value::as_str)
                                {
                                    transaction
                                        .execute(
                                            "INSERT INTO tool_owners(conversation_id,call_id,message_ordinal,message_id)
                                             VALUES(rustx_conversation_row(),?1,?2,?3)",
                                            rusqlite::params![call_id, ordinal, msg_id],
                                        )
                                        .map_err(|e| storage(format!("copy tool_owners: {e}")))?;
                                }
                            }
                        }
                    }
                    if let Some(inherited) = record_val.get("inherited") {
                        transaction
                            .execute(
                                "INSERT INTO inherited_turns(conversation_id,entry_id,turn_ordinal,message_id,membership_digest)
                                 VALUES(rustx_conversation_row(),?1,?2,?3,?4)",
                                rusqlite::params![
                                    entry_id,
                                    inherited.get("turn").and_then(serde_json::Value::as_i64),
                                    parsed.get("message_id").and_then(serde_json::Value::as_str),
                                    inherited.get("digest").and_then(serde_json::Value::as_str),
                                ],
                            )
                            .map_err(|e| storage(e.to_string()))?;
                    }
                }
            }
            if tk == Some("inherited_turn") {
                let prov = parsed
                    .get("record")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    .and_then(|v| v.get("provenance_id").and_then(serde_json::Value::as_str).map(str::to_owned));
                transaction
                    .execute(
                        "INSERT INTO inherited_turns(conversation_id,entry_id,provenance_id)
                         VALUES(rustx_conversation_row(),?1,?2)",
                        rusqlite::params![entry_id, prov],
                    )
                    .map_err(|e| storage(e.to_string()))?;
                if let Some(excluded) = parsed.get("branch_excluded").and_then(serde_json::Value::as_i64) {
                    transaction
                        .execute(
                            "INSERT INTO branch_marks(conversation_id,entry_id,branch_excluded)
                             VALUES(rustx_conversation_row(),?1,?2)",
                            rusqlite::params![entry_id, excluded],
                        )
                        .map_err(|e| storage(e.to_string()))?;
                    transaction
                        .execute(
                            "UPDATE conversations SET branch_excluded=max(branch_excluded,?1) WHERE id=rustx_conversation_row()",
                            [excluded],
                        )
                        .map_err(|e| storage(e.to_string()))?;
                } else {
                    transaction
                        .execute(
                            "INSERT INTO branch_terminals(conversation_id,entry_id,transcript_kind,wire_sequence)
                             VALUES(rustx_conversation_row(),?1,'inherited_turn',NULL)",
                            [entry_id],
                        )
                        .map_err(|e| storage(e.to_string()))?;
                }
            }
        }
    }
    for (index, (record_bytes, message, member, cursor)) in descriptors.into_iter().enumerate() {
        let inline = pages::index_message(transaction, index as u64 + 1, message)?;
        if let Some(member) = member {
            copy_member(transaction, message.id(), member)?;
        }
        let _ = optional_display_layout(transaction, || {
            observation::index::index_message_capture(
                transaction,
                conversation,
                message,
                Some(index as u64 + 1),
                cursor,
                seed.inbound_receipts()
                    .get(&(index + 1))
                    .copied()
                    .map(observation::index::Adoption::Inherited),
                member.is_none_or(|member| member.raw.is_empty()),
                inline.filter(|_| record_bytes <= 8192),
            )
        })?;
    }
    for ((assistant, block), (ordinal, _)) in tools.calls {
        super::super::tools::import_call(transaction, ordinal as u64, assistant, block)?;
    }
    Ok(())
}
