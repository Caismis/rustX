use super::{
    ConversationStoreError, MessageBlock, MessageRecord, SurfaceRevision, Transaction,
    TranscriptCursor, encode, observation, observation_state, optional_display_layout,
    pending_message_exists, seq_to_i64, storage, transcript_visible_message,
};
use crate::LineageSeed;
use rusqlite::types::Value;
use rustx_types::message::types::{AssistantContentBlock, InboundKind, UserSource};
use rustx_types::runtime::identity::MessageId;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const INSERT_LEDGER: &str = "
    INSERT INTO entries(id,context,kind,at,record,ordinary_user,human_activity_at,
        human_activity_max_seconds,human_activity_max_nanos,opening_preview,native_todo,
        ordinary_human,title_source_text,todo_publication,transcript_kind,transcript_rank,
        observation_identity_digest)
    SELECT ?2+rowid,value->>'$.context',value->>'$.kind',?3,value->>'$.record',
        coalesce(value->>'$.ordinary_user',0),value->>'$.human_activity_at',
        value->>'$.activity_seconds',value->>'$.activity_nanos',value->>'$.opening_preview',
        coalesce(value->>'$.native_todo',0),coalesce(value->>'$.ordinary_human',0),
        value->>'$.title_source_text',coalesce(value->>'$.todo_publication',0),
        value->>'$.transcript_kind',value->>'$.transcript_rank',unhex(value->>'$.identity')
    FROM rarray(?1) ORDER BY rowid";

#[derive(serde::Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct Entry {
    context: u8,
    kind: &'static str,
    record: String,
    ordinary_user: bool,
    ordinary_human: bool,
    native_todo: bool,
    todo_publication: bool,
    human_activity_at: Option<String>,
    activity_seconds: Option<i64>,
    activity_nanos: Option<u32>,
    opening_preview: Option<String>,
    title_source_text: Option<String>,
    transcript_kind: Option<&'static str>,
    transcript_rank: Option<u64>,
    identity: String,
}

#[derive(Default)]
struct ToolHistory<'a> {
    assistants: BTreeMap<&'a MessageId, &'a rustx_types::message::types::AssistantMessageBlock>,
    results: BTreeSet<(&'a MessageId, u32)>,
    open: usize,
}

impl<'a> ToolHistory<'a> {
    fn keep(&mut self, message: &'a MessageBlock) -> Result<(), ConversationStoreError> {
        use super::super::tools;
        match message {
            MessageBlock::Assistant(assistant) => {
                let mut calls = BTreeSet::new();
                for (_, call) in tools::calls(assistant) {
                    if !calls.insert(&call.id) {
                        return Err(ConversationStoreError::InvalidReference(format!(
                            "Assistant contains duplicate Tool call {}",
                            call.id
                        )));
                    }
                }
                self.open += calls.len();
                self.assistants.insert(&assistant.id, assistant);
            }
            MessageBlock::Tool(result) => {
                let owner = &result.occurrence;
                if !self
                    .assistants
                    .get(&owner.assistant_message_id)
                    .is_some_and(|assistant| {
                        !assistant.aborted
                            && matches!(assistant.content.get(owner.block_index.get() as usize),
                        Some(AssistantContentBlock::ToolCall(call))
                            if call.id == result.tool_call_id && call.tool_id == result.tool_id)
                    })
                {
                    return Err(ConversationStoreError::InvalidReference(
                        "tool result does not name a matching canonical Assistant call".into(),
                    ));
                }
                if !self
                    .results
                    .insert((&owner.assistant_message_id, owner.block_index.get()))
                {
                    return Err(ConversationStoreError::InvalidReference(
                        "canonical Tool occurrence already has a result".into(),
                    ));
                }
                self.open -= 1;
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
    last_activity: &mut Option<(i64, u32)>,
    rank: &mut u64,
) -> Result<Entry, ConversationStoreError> {
    let user = match message {
        MessageBlock::User(user) if user.kind == InboundKind::Message => Some(user),
        _ => None,
    };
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
        record: encode(
            &MessageRecord {
                id: message.id(),
                message_ordinal: seq_to_i64(ordinal as u64)?,
                surface_revision: ordinal as u64,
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
                raw_tool_arguments: None,
            },
            "copied canonical entry",
        )?,
        ordinary_user: user.is_some(),
        ordinary_human,
        human_activity_at: activity.map(|time| time.to_rfc3339()),
        activity_seconds: maximum.map(|value| value.0),
        activity_nanos: maximum.map(|value| value.1),
        opening_preview: user.and_then(crate::preview::preview_of),
        title_source_text: ordinary_human
            .then(|| super::super::first_human::bounded_text(message))
            .flatten(),
        native_todo: observation_state::todo_value(message).is_some(),
        todo_publication: rustx_types::tools::todo::is_publication(message),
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
) -> Result<(), ConversationStoreError> {
    for ordinal in ordinals.into_iter().flatten() {
        *rank += 1;
        rows.push(Value::Text(encode(
            &serde_json::json!({
                "context": 0,
                "kind": "inherited_turn",
                "record": serde_json::json!({"provenance_id": ordinal.to_string()}).to_string(),
                "transcript_kind": "inherited_turn",
                "transcript_rank": *rank,
            }),
            "copied terminal entry",
        )?));
    }
    Ok(())
}

pub(in crate::sqlite::canonical) fn copy(
    transaction: &Transaction<'_>,
    conversation: &rustx_types::runtime::identity::ConversationId,
    seed: &LineageSeed,
) -> Result<SurfaceRevision, ConversationStoreError> {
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
    terminals(&mut rows, terminal_ordinals.get(&None), &mut rank)?;
    for (index, message) in seed.canonical().iter().enumerate() {
        if queued && pending_message_exists(transaction, message.id())? {
            return Err(ConversationStoreError::DuplicateMessageId(
                message.id().clone(),
            ));
        }
        tools.keep(message)?;
        let ordinal = index + 1;
        let adopted = batches
            .peek()
            .filter(|batch| batch.contains(&ordinal))
            .and_then(|batch| (*batch.start() < ordinal).then_some(*batch.start()));
        batches.next_if(|batch| *batch.end() == ordinal);
        let entry = entry(
            message,
            ordinal,
            adopted,
            seed,
            &mut last_activity,
            &mut rank,
        )?;
        let position = base
            .checked_add(rows.len() as u64 + 1)
            .ok_or_else(|| storage("copied entry position exhausted"))?;
        descriptors.push((
            message,
            entry
                .transcript_rank
                .map(|_| TranscriptCursor::new(position)),
        ));
        rows.push(Value::Text(encode(&entry, "copied ledger entry")?));
        terminals(
            &mut rows,
            terminal_ordinals.get(&Some(message.id())),
            &mut rank,
        )?;
    }
    if !rows.is_empty() {
        rusqlite::vtab::array::load_module(transaction)
            .map_err(|error| storage(format!("bind copied ledger: {error}")))?;
        transaction
            .execute(
                INSERT_LEDGER,
                rusqlite::params![Rc::new(rows), base, chrono::Utc::now().timestamp_millis()],
            )
            .map_err(|error| storage(format!("copy frozen ledger: {error}")))?;
    }
    if tools.open != 0 {
        transaction.execute(
            "UPDATE conversations SET record=json_set(record,'$.open_tools',?1) WHERE rowid=rustx_conversation_row()",
            [tools.open],
        ).map_err(|error| storage(format!("record copied open tools: {error}")))?;
    }
    for (index, (message, cursor)) in descriptors.into_iter().enumerate() {
        crate::sqlite::content::pages::index_message(transaction, index as u64 + 1, message)?;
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
                true,
            )
        })?;
    }
    Ok(SurfaceRevision::new(seed.canonical().len() as u64))
}
