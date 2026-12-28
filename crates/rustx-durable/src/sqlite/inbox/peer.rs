use super::{
    AcceptedInbound, Connection, ConversationStoreError, FixedStatements, InboundDraft,
    InboundKind, InboundSequence, MessageBlock, MessageId, OptionalExtension,
    SqliteConversationStore, Transaction, UserContentBlock, UserSource, decode, insert_new_inbound,
    load_message_tx, load_pending_exact, load_transcript_reference, reading,
};
use crate::{PeerAnswer, PeerReceipt};
use rustx_types::message::types::AssistantContentBlock;

pub(super) fn lookup(
    connection: &Connection,
    key: &str,
) -> Result<Option<PeerReceipt>, ConversationStoreError> {
    if !key
        .strip_prefix("peer:")
        .is_some_and(crate::inbox::valid_public_input_id)
    {
        return Err(ConversationStoreError::InvalidReference(
            "invalid peer key".into(),
        ));
    }
    connection.query_row_cached(
        "SELECT inbound_sequence,record->>'$.id',coalesce(record->>'$.kind',record->>'$.intent')='message'
         FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND correlation=?1",
        [key],
        |row| Ok(PeerReceipt {
            inbound_sequence: InboundSequence::new(row.get(0)?),
            message_id: MessageId::new(row.get::<_, String>(1)?),
            steering: row.get(2)?,
        }),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, "read peer receipt"))
}

pub(super) fn accept(
    store: &SqliteConversationStore,
    tx: &Transaction<'_>,
    mut draft: InboundDraft,
    expected: Option<&rustx_types::runtime::identity::AttemptId>,
) -> Result<AcceptedInbound, ConversationStoreError> {
    let key = draft.correlation.as_deref().unwrap_or_default();
    if draft.message_id.is_some()
        || !matches!(&draft.source, UserSource::Session { session_id, name } if !session_id.trim().is_empty() && !name.trim().is_empty())
        || !matches!(
            draft.kind,
            InboundKind::Message | InboundKind::QueuedMessage
        )
        || !matches!(draft.content.as_slice(), [UserContentBlock::Text(block)] if !block.text.trim().is_empty())
    {
        return Err(ConversationStoreError::InvalidReference(
            "invalid peer input".into(),
        ));
    }
    let Some(receipt) = lookup(tx, key)? else {
        let active = if let Some(attempt) = expected {
            tx.query_row_cached(
                "SELECT EXISTS(SELECT 1 FROM json_each(record,'$.recovery.attempts') a
                 WHERE a.key=?1 AND a.value->>'$.started' > coalesce(record->>'$.inbound_recovered',0))
                 FROM conversations WHERE rowid=rustx_conversation_row()",
                [attempt.as_str()], |row|row.get::<_,bool>(0)
            ).map_err(|e|crate::sqlite::sqlite_error(&e,"verify peer steering attempt"))?
        } else {
            false
        };
        draft.kind = if active {
            InboundKind::Actionable
        } else {
            InboundKind::QueuedMessage
        };
        return insert_new_inbound(store, tx, draft);
    };
    let conflict = || ConversationStoreError::CorrelationConflict {
        correlation: key.to_owned(),
    };
    let cursor = load_transcript_reference(tx, "message", receipt.message_id.as_str())?;
    let message = if cursor.is_some() {
        let MessageBlock::User(message) = load_message_tx(tx, &receipt.message_id)? else {
            return Err(conflict());
        };
        message
    } else {
        load_pending_exact(tx, receipt.inbound_sequence)?
            .ok_or_else(conflict)?
            .message
    };
    if message.source != draft.source || message.content != draft.content {
        return Err(conflict());
    }
    Ok(AcceptedInbound {
        goal_observation: None,
        pending_observation: None,
        read_cut: reading::cut(tx, &store.conversation_id)?,
        sequence: receipt.inbound_sequence,
        message_id: receipt.message_id,
        message,
        transcript_cursor: cursor,
        retried: true,
    })
}

pub(super) fn answers(
    connection: &Connection,
    entries: usize,
    mut bytes: usize,
) -> Result<Vec<PeerAnswer>, ConversationStoreError> {
    if !(1..=100).contains(&entries) {
        return Err(ConversationStoreError::InvalidReference(
            "invalid peer answer window".into(),
        ));
    }
    let mut statement = connection.prepare(
        "WITH recent AS MATERIALIZED (
            SELECT message_ordinal,message_id,conversation_id FROM canonical_messages
            ORDER BY message_ordinal DESC LIMIT ?1
        )
        SELECT m.message_json,t.at,
            (SELECT u.message_json->'$.source' FROM canonical_messages u
             WHERE u.message_ordinal<r.message_ordinal AND u.message_json->>'$.role'='user'
             AND u.message_json->>'$.kind'='message'
             ORDER BY u.message_ordinal DESC LIMIT 1)
        FROM recent r
        JOIN entries m ON m.conversation_id=r.conversation_id AND m.message_id=r.message_id
        JOIN entries a ON a.conversation_id=r.conversation_id AND a.event_message_id=r.message_id
          AND a.event_kind='assistant_message_committed'
        JOIN entries t ON t.conversation_id=r.conversation_id AND t.terminal_key='attempt:'||a.attempt_id
          AND t.event_kind='attempt_completed' AND t.event_json->>'$.event.finish_reason.type' IN ('stop','refusal')
        WHERE a.wire_sequence<t.wire_sequence
          AND NOT EXISTS (SELECT 1 FROM entries later WHERE later.conversation_id=r.conversation_id
            AND later.attempt_key=a.attempt_key AND later.event_kind='assistant_message_committed'
            AND later.wire_sequence>a.wire_sequence)
        ORDER BY r.message_ordinal DESC"
    ).map_err(|e| crate::sqlite::sqlite_error(&e, "prepare peer answers"))?;
    let rows = statement
        .query_map([entries], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| crate::sqlite::sqlite_error(&e, "query peer answers"))?;
    let mut answers = Vec::new();
    for row in rows {
        let (json, at, source) =
            row.map_err(|e| crate::sqlite::sqlite_error(&e, "read peer answer"))?;
        let MessageBlock::Assistant(message) = decode(&json, "peer answer")? else {
            continue;
        };
        if message.aborted
            || message
                .content
                .iter()
                .any(|b| matches!(b, AssistantContentBlock::ToolCall(_)))
        {
            continue;
        }
        let mut text = String::new();
        let mut truncated = false;
        for block in message.content {
            let part = match block {
                AssistantContentBlock::Text(b) => b.text,
                AssistantContentBlock::Refusal(b) => b.text,
                _ => continue,
            };
            let end = part.floor_char_boundary(bytes);
            text.push_str(&part[..end]);
            bytes -= end;
            if end < part.len() {
                truncated = true;
                break;
            }
        }
        if text.is_empty() && !truncated {
            continue;
        }
        answers.push(PeerAnswer {
            text,
            at,
            author: source
                .map(|s| decode(&s, "peer answer source"))
                .transpose()?,
            truncated,
        });
    }
    answers.reverse();
    Ok(answers)
}
