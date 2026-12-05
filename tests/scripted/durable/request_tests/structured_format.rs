//! Frozen request format boundaries across real file-backed Store opens.

use super::*;
use crate::runtime::auxiliary::output::AuxiliaryOutputFormat;
use rustx_types::model::structured::{ResponseSchema, StructuredOutputStrategy};

fn persist_request(
    store: &SqliteConversationStore,
    structured: bool,
    native: bool,
) -> (RequestSnapshot, ModelRequest) {
    store
        .initialize(&[user_message("input", "frozen input")])
        .unwrap();
    let (mut snapshot, mut request) = super::manifest_store::selected_snapshot(store, 1);
    request.invocation.capabilities.json_schema_output = native;
    let format = if structured {
        AuxiliaryOutputFormat::JsonSchema(
            ResponseSchema::new(
                "stored_answer".into(),
                serde_json::json!({
                    "type": "object",
                    "properties": {"answer": {"type": "string"}},
                    "required": ["answer"],
                    "additionalProperties": false
                }),
                1024,
            )
            .unwrap(),
        )
    } else {
        AuxiliaryOutputFormat::Text
    };
    let request = format.prepare(request).unwrap();
    snapshot.invocation = request.invocation.clone();
    snapshot.effective_system_prompt = request.effective_system_prompt.clone();
    snapshot
        .freeze_input(store.conversation_id(), &request)
        .unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    (snapshot, request)
}

#[test]
fn current_format_text_and_structured_requests_reconstruct_exactly_after_reopen() {
    for structured in [false, true] {
        for native in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("current.sqlite");
            let conversation = ConversationId::generate();
            let (snapshot, expected) = {
                let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
                persist_request(&store, structured, native)
            };
            for create_if_missing in [false, true] {
                let reopened = if create_if_missing {
                    SqliteConversationStore::open(conversation.clone(), &path)
                } else {
                    SqliteConversationStore::open_existing(conversation.clone(), &path)
                }
                .unwrap();
                assert_eq!(
                    reopened
                        .load_request_snapshot(&snapshot.request_id)
                        .unwrap(),
                    snapshot
                );
                let restored = reopened
                    .reconstruct_model_request(&snapshot.request_id)
                    .unwrap();
                assert_eq!(restored, expected);
                assert_eq!(
                    restored.semantic_input_fingerprint(),
                    snapshot.semantic_input_fingerprint
                );
                assert_eq!(restored.invocation.capabilities.json_schema_output, native);
                assert_eq!(
                    restored
                        .response_schema
                        .as_ref()
                        .map(|schema| schema.strategy.clone()),
                    structured.then_some(if native {
                        StructuredOutputStrategy::Native
                    } else {
                        StructuredOutputStrategy::Prompt
                    })
                );
            }
        }
    }
}
