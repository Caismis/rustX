use super::{SqliteConversationStore, encode, storage};
use crate::ConversationStoreError;
use crate::records::{documents, sql_error};
use crate::script::{Admission, Handover, ParkDependencies, ScriptJournal};
use rustx_types::message::types::ToolCallOccurrenceRef;

const KIND: &str = "code_mode";

const RECEIPT: &str = "script_handover";

impl ScriptJournal for SqliteConversationStore {
    fn script_approval_requested(
        &self,
        child: &rustx_types::tools::types::ToolInvocationId,
    ) -> Result<bool, ConversationStoreError> {
        let key = super::journal::reference::native_approval_key(child);
        self.read_transaction(|tx| Ok(super::journal::terminal_sequence(tx, &key)?.is_some()))
    }

    fn script_handover(&self) -> Result<Option<Handover>, ConversationStoreError> {
        self.read_transaction(|tx| {
            documents::read_document(tx, self.conversation_id.as_str(), RECEIPT, "latest")?
                .map(|doc| super::decode(&doc.content, RECEIPT))
                .transpose()
        })
    }

    fn script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        revision: u64,
    ) -> Result<Option<String>, ConversationStoreError> {
        let key = encode(owner, KIND)?;
        self.read_transaction(|tx| {
            let scope = self.conversation_id.as_str();
            if documents::live_revision(tx, scope, KIND, &key)?.unwrap_or(0) < revision {
                return Ok(None);
            }
            tx.query_row(
                "SELECT content FROM document_revisions WHERE document_id=(
                   SELECT id FROM documents WHERE owner_id=rustx_conversation_row()
                   AND scope_kind='conversation' AND family=0 AND kind=?1 AND key_value=?2
                 ) AND seq=?3",
                rusqlite::params![KIND, key, revision],
                |row| row.get(0),
            )
            .map(Some)
            .map_err(|e| sql_error("read script transition", &e))
        })
    }

    fn commit_script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        expected: u64,
        revisions: Vec<String>,
        park: Option<ParkDependencies>,
    ) -> Result<bool, ConversationStoreError> {
        let key = encode(owner, KIND)?;
        let scope = self.conversation_id.clone();
        self.write_batch_without_prefix(move |tx| {
            let scope = scope.as_str();
            if documents::live_revision(tx, scope, KIND, &key)?.unwrap_or(0) != expected {
                return Err(storage("stale Code Mode controller"));
            }
            if let Some(park) = park {
                if park.children.is_empty() {
                    return Err(storage("cannot park without a native wait"));
                }
                for child in park.children {
                    if !super::wait::pending_wait(tx, &park.attempt, &child)? {
                        return Ok(false);
                    }
                }
            }
            if revisions.is_empty() {
                return Err(storage("empty script transition"));
            }
            for (index, transition) in revisions.iter().enumerate() {
                if expected == 0 && index == 0 {
                    documents::create_document_base(tx, scope, KIND, &key, None, transition)?;
                } else {
                    documents::append_document_revision(tx, scope, KIND, &key, transition)?;
                }
            }
            Ok(true)
        })
    }
}

pub(super) fn retire(
    tx: &rusqlite::Transaction<'_>,
    scope: &str,
    owner: &ToolCallOccurrenceRef,
) -> Result<Option<Handover>, ConversationStoreError> {
    let key = encode(owner, KIND)?;
    if documents::live_revision(tx, scope, KIND, &key)?.is_none() {
        return Ok(None);
    }
    let body: String = tx
        .query_row(
            "SELECT content FROM addressed_revisions WHERE scope=rustx_conversation_row()
        AND kind=?1 AND key=?2 AND seq=1",
            rusqlite::params![KIND, key],
            |r| r.get(0),
        )
        .map_err(|e| sql_error("read script admission", &e))?;
    let admission: Admission = super::decode(&body, KIND)?;
    documents::retire_document(tx, scope, KIND, &key)?;
    Ok(Some(Handover {
        attempt: admission.attempt,
        principal: admission.principal,
        assistant: owner.assistant_message_id.clone(),
        binding: admission.binding,
        turn: admission.turn,
        sequence: 0,
    }))
}

pub(super) fn handover(
    tx: &rusqlite::Transaction<'_>,
    scope: &str,
    mut receipt: Handover,
    next: &rustx_types::events::types::RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    if next.attempt_id.as_ref() != Some(&receipt.attempt)
        || next
            .turn_id
            .as_ref()
            .and_then(|id| id.as_str().parse::<u32>().ok())
            != receipt.turn.checked_add(1)
    {
        return Err(storage("script handover does not match the next turn"));
    }
    receipt.sequence = next.sequence;
    documents::put_document_current(
        tx,
        scope,
        RECEIPT,
        "latest",
        None,
        None,
        &encode(&receipt, RECEIPT)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanonicalStore, ConversationStore};
    use rustx_types::message::types::ContentBlockIndex;
    use rustx_types::runtime::identity::{AttemptId, MessageId};
    use rustx_types::tools::types::ToolInvocationId;

    #[test]
    fn stale_controller_and_missing_wait_cannot_advance_the_reopened_frontier() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let id = rustx_types::runtime::identity::ConversationId::generate();
        let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let owner =
            ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(0));
        let attempt = AttemptId::new("attempt");
        let child = ToolInvocationId::Programmatic {
            parent: owner.clone(),
            attempt_id: attempt.clone(),
            child_sequence: 1,
        };
        let admission = Admission {
            attempt: attempt.clone(),
            principal: rustx_types::runtime::identity::AgentId::new("root"),
            turn: 1,
            invocation: rustx_types::tools::types::ToolInvocation {
                id: ToolInvocationId::Agent {
                    call_id: rustx_types::runtime::identity::ToolCallId::new("script"),
                },
                tool_id: rustx_types::runtime::identity::ToolId::new("codemode"),
                tool_name: "codemode".into(),
                mode: rustx_types::tools::types::ToolInvocationMode::Foreground,
                arguments: serde_json::json!({"code":"return 1"}),
            },
            binding: "original".into(),
            post: None,
        };
        assert!(
            store
                .commit_script_transition(&owner, 0, vec![encode(&admission, KIND).unwrap()], None)
                .unwrap()
        );
        assert!(
            !store
                .commit_script_transition(
                    &owner,
                    1,
                    vec!["{}".into()],
                    Some(ParkDependencies {
                        attempt,
                        children: vec![child]
                    })
                )
                .unwrap()
        );
        assert!(
            store
                .commit_script_transition(&owner, 1, vec!["{}".into(), "broken".into()], None)
                .is_err()
        );
        assert_eq!(store.script_transition(&owner, 2).unwrap(), None);
        let payload = serde_json::json!({"value":"a".repeat(1_500_000),"missing":null}).to_string();
        assert!(
            store
                .commit_script_transition(&owner, 1, vec![payload.clone()], None)
                .unwrap()
        );
        drop(store);
        let store = SqliteConversationStore::open(id, &path).unwrap();
        assert!(
            store
                .commit_script_transition(&owner, 1, vec!["{}".into()], None)
                .is_err()
        );
        assert_eq!(store.script_transition(&owner, 2).unwrap(), Some(payload));
        assert_eq!(store.script_transition(&owner, 3).unwrap(), None);
        let retired = owner.clone();
        let scope = store.conversation_id().clone();
        let receipt = store
            .write_batch(move |tx| super::retire(tx, scope.as_str(), &retired))
            .unwrap()
            .unwrap();
        assert_eq!(receipt.binding, admission.binding);
        assert!(store.script_transition(&owner, 1).unwrap().is_none());
        assert!(
            store
                .commit_script_transition(&owner, 0, vec!["{}".into()], None)
                .is_err()
        );
    }
}
