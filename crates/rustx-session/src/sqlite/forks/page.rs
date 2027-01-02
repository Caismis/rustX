use super::{
    AttemptId, Connection, ConversationId, FixedStatements, MessageId, OptionalExtension, Path,
    SessionReader, StoreError, sqlite_error, storage,
};
use crate::observation::{ObservationReadCut, turn::TurnProcessView};
use crate::response::CompletedResponseProvenance;
use crate::sqlite::{lineage, observation_members, provenance};
use std::collections::BTreeMap;

type Display = (Option<TurnProcessView>, Option<CompletedResponseProvenance>);

#[derive(Default)]
pub(in crate::sqlite) struct Page {
    parent: Option<SessionReader>,
    attempts: BTreeMap<(ConversationId, AttemptId), Display>,
}

struct Owner {
    id: ConversationId,
    journal: u64,
    ledger: u64,
    message: Option<MessageId>,
    assistant: Option<MessageId>,
    terminal: Option<i64>,
    attempt: Option<AttemptId>,
}

impl Owner {
    fn at(connection: &Connection, cursor: u64, ledger: u64) -> Result<Option<Self>, StoreError> {
        connection.query_row_cached(
            "SELECT p.key,f.journal,f.ledger,e.message_id,
             CASE WHEN e.transcript_kind='message'
                       AND e.record->>'$.message.id'=e.message_id
                       AND e.record->>'$.message.role'=e.header_json->>'$.role'
                  THEN CASE WHEN e.header_json->>'$.role'='assistant' THEN e.message_id ELSE (
                    SELECT a.message_id FROM ledger_entries a
                    WHERE a.message_id=e.record->>'$.message.occurrence.assistant_message_id'
                      AND a.message_ordinal<e.message_ordinal
                      AND a.record->>'$.message.id'=a.message_id
                      AND a.record->>'$.message.role'='assistant'
                      AND NOT coalesce(a.record->>'$.message.aborted',0)
                      AND json_type(e.record,'$.message.occurrence.block_index')='integer'
                      AND e.record->>'$.message.occurrence.block_index'>=0
                      AND (NOT EXISTS(SELECT 1 FROM main.tool_events te WHERE te.conversation_id=e.conversation_id AND te.wire_sequence=e.wire_sequence) OR
                        EXISTS(SELECT 1 FROM main.tool_events te WHERE te.conversation_id=e.conversation_id AND te.wire_sequence=e.wire_sequence
                          AND (a.message_ordinal,e.record->>'$.message.occurrence.block_index')=(te.ledger,te.block_index)))
                      AND json_extract(a.record,'$.message.content['||(e.record->>'$.message.occurrence.block_index')||'].type')='tool_call'
                      AND json_extract(a.record,'$.message.content['||(e.record->>'$.message.occurrence.block_index')||'].id')=e.record->>'$.message.tool_call_id'
                      AND json_extract(a.record,'$.message.content['||(e.record->>'$.message.occurrence.block_index')||'].tool_id')=e.record->>'$.message.tool_id'
                  ) END END,
             CASE WHEN e.transcript_kind='inherited_turn' THEN e.record->>'$.provenance_id' END,
             CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id WHEN e.attempt_num IS NOT NULL THEN coalesce(e.wire_conversation_id,p.key) || '-attempt-' || e.attempt_num END
             FROM main.entries e CROSS JOIN temp.fork_chain f ON f.id=e.conversation_id
             CROSS JOIN main.conversations p ON p.id=f.id
             WHERE e.id=?1 AND (
               (e.transcript_kind='message' AND e.id<=f.through AND e.message_ordinal<=?2 AND e.header_json->>'$.role' IN ('assistant','tool'))
               OR (e.transcript_kind IN ('attempt_terminal','inherited_turn') AND EXISTS(
                  SELECT 1 FROM temp.fork_terminals t WHERE t.id=e.id)))",
            [cursor,ledger],|row| Ok(Self{
                id:ConversationId::new(row.get::<_,String>(0)?),journal:row.get(1)?,ledger:row.get(2)?,
                message:row.get::<_,Option<String>>(3)?.map(MessageId::new),
                assistant:row.get::<_,Option<String>>(4)?.map(MessageId::new),
                terminal:row.get(5)?,attempt:row.get::<_,Option<String>>(6)?.map(AttemptId::new)
            })
        ).optional().map_err(|error|sqlite_error(&error,"read inherited page owner"))
    }

    fn seed(&self, connection: &Connection) -> Result<lineage::SelectedAttempt, StoreError> {
        if let Some(ordinal) = self.terminal {
            return Ok((Some(provenance::turn_at(connection, ordinal)?), None));
        }
        let assistant = self
            .assistant
            .as_ref()
            .ok_or_else(|| storage("inherited member has no assistant"))?;
        let messages = std::slice::from_ref(assistant);
        let mut turns = provenance::selected_turns(connection, messages)?;
        let mut response = provenance::selected_responses(connection, messages)?.pop();
        if let Some(turn) = turns.last_mut() {
            let mut members = Vec::new();
            for member in turn.process_message_ids.drain(..) {
                if lineage::retained_message(connection, &member, self.ledger)? {
                    members.push(member);
                }
            }
            turn.process_message_ids = members;
        }
        if let Some(value) = &response
            && !lineage::retained_message(connection, &value.closing_message_id, self.ledger)?
        {
            response = None;
        }
        Ok((turns.pop(), response))
    }
}

impl Page {
    pub(in crate::sqlite) fn read(
        &mut self,
        connection: &Connection,
        cut: &ObservationReadCut,
        cursor: u64,
    ) -> Result<Display, StoreError> {
        let Some(owner) = Owner::at(connection, cursor, cut.ledger_through)? else {
            return Ok((None, None));
        };
        if owner.message.is_some() && owner.assistant.is_none() {
            return Err(storage(
                "inherited message identity or Tool occurrence mismatch",
            ));
        }
        if self
            .parent
            .as_ref()
            .is_none_or(|parent| parent.conversation_id != owner.id)
        {
            let path = connection
                .path()
                .map(Path::new)
                .ok_or_else(|| storage("tree fork requires a Session store"))?;
            self.parent = Some(SessionReader::open_fork_parent(owner.id.clone(), path)?);
        }
        let parent = self.parent.as_ref().expect("selected parent");
        let (process, response) = parent.read_transaction(|tx| {
            let attempt = match &owner.assistant {
                Some(message) => {
                    observation_members::attempt_for_message(tx, message.as_str(), owner.journal)?
                        .map(AttemptId::new)
                }
                None => owner.attempt.clone(),
            };
            let fallback = owner.message.is_none().then_some(
                rustx_transcript::durable::canonical::TranscriptCursor::new(cursor),
            );
            let Some(attempt) = attempt else {
                return display(connection, cut, owner.seed(tx)?, fallback);
            };
            let key = (owner.id.clone(), attempt);
            if let Some(selected) = self.attempts.get(&key) {
                return Ok(selected.clone());
            }
            let selected =
                lineage::selected_attempt(tx, &owner.id, &key.1, owner.journal, owner.ledger)?;
            let row = display(connection, cut, selected, fallback)?;
            self.attempts.insert(key, row.clone());
            Ok(row)
        })?;
        Ok((
            process,
            response.filter(|value| Some(&value.closing_message_id) == owner.message.as_ref()),
        ))
    }
}

fn display(
    connection: &Connection,
    cut: &ObservationReadCut,
    (turn, response): lineage::SelectedAttempt,
    fallback: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
) -> Result<Display, StoreError> {
    let closing = response
        .as_ref()
        .map(|value| value.closing_message_id.as_str());
    let process = if let Some(turn) = turn {
        let counts = if turn.id.attempt_id.as_str().len() > 512 {
            super::members(connection, |item| item.id == turn.id)?
                .ok_or_else(|| storage("missing inherited turn ordinal"))?
        } else {
            observation_members::inherited_turn_members(connection, &turn, closing, None)?
        };
        observation_members::process_view(connection, cut, counts, fallback)?
    } else {
        None
    };
    Ok((process, response))
}
