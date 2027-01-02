use super::{Session, encode, storage};
use crate::StoreError;
use crate::records::sql_error;
use crate::script::{Admission, ParkDependencies};
use rusqlite::OptionalExtension;
use rustx_transcript::message::types::ToolCallOccurrenceRef;

const KIND: &str = "code_mode";

impl Session {
    pub fn start_resumable_tool(
        &self,
        owner: &ToolCallOccurrenceRef,
        admission: Admission,
    ) -> Result<rustx_events::types::RuntimeEventEnvelope, StoreError> {
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        let invocation = &admission.tool.invocation;
        let event = RuntimeEventEnvelope {
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(admission.attempt.clone()),
            turn_id: Some(rustx_identity::TurnId::new(admission.tool.turn.to_string())),
            event_id: rustx_identity::EventId::new(""),
            timestamp: chrono::Utc::now(),
            sequence: 0,
            event: RuntimeEvent::ToolExecutionStarted {
                tool_call_id: invocation
                    .id
                    .canonical_call_id()
                    .ok_or_else(|| storage("a resumable tool must own a canonical call"))?
                    .clone(),
                tool_id: invocation.tool_id.clone(),
            },
            tool_occurrence: None,
            observation: None,
        };
        let assistant = owner.assistant_message_id.clone();
        let grant = crate::work::ToolResume::Rejoin {
            tool: admission.tool,
            binding: admission.binding,
        };
        let store = self.clone();
        let committed = self.write_batch(move |tx| {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_event_remaining) {
                return Err(storage("fault injected: event commit"));
            }
            crate::process_death::reach_event("before:event", &event.event);
            let started = super::journal::append_entry(
                &store.conn,
                tx,
                &store.conversation_id,
                event,
                super::journal::Append::Resumable(&assistant, &grant),
            )?;
            crate::process_death::reach("before:script_admission");
            Ok(started.event)
        })?;
        crate::process_death::reach("after:script_admission");
        crate::process_death::reach_event("after:event", &committed.event);
        Ok(committed)
    }

    /// A controller can create the replay log only while its call is running.
    pub fn begin_script(
        &self,
        owner: &ToolCallOccurrenceRef,
        attempt: &rustx_identity::AttemptId,
        call_id: &rustx_identity::ToolCallId,
        record: String,
    ) -> Result<(), StoreError> {
        let key = encode(owner, KIND)?;
        let call = encode(&(attempt, call_id), "call key")?;
        let assistant = owner.assistant_message_id.clone();
        self.write_batch(move |tx| {
            let inserted = tx
                .execute(
                    "INSERT INTO documents(scope,kind,key,seq,content)
                 SELECT t.conversation_id,?1,?2,1,?3
                 FROM tasks t JOIN conversations c ON c.id=t.conversation_id
                 WHERE t.conversation_id=rustx_conversation_row() AND t.kind='foreground_call'
                   AND t.task_key=?4 AND t.status='running' AND c.task->>'$.assistant'=?5
                 ON CONFLICT(scope,kind,key,seq) DO NOTHING",
                    rusqlite::params![KIND, key, record, call, assistant.as_str()],
                )
                .map_err(|e| sql_error("begin script", &e))?;
            if inserted != 1 {
                return Err(storage("stale Code Mode controller"));
            }
            Ok(())
        })
    }

    pub(crate) fn script_parked(
        &self,
        owner: &ToolCallOccurrenceRef,
        attempt: &rustx_identity::AttemptId,
    ) -> Result<bool, StoreError> {
        let key = encode(owner, KIND)?;
        self.read_transaction(|tx| {
            let park: Option<String> = tx
                .query_row(
                    "SELECT content->'$.Park' FROM documents
                 WHERE scope=rustx_conversation_row() AND kind=?1 AND key=?2
                 ORDER BY seq DESC LIMIT 1",
                    rusqlite::params![KIND, key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| sql_error("read script park", &e))?
                .flatten();
            let Some(park) = park else { return Ok(false) };
            let children: Vec<u32> = super::decode(&park, KIND)?;
            for child_sequence in children {
                let child = rustx_transcript::tools::types::ToolInvocationId::Programmatic {
                    attempt_id: attempt.clone(),
                    parent: owner.clone(),
                    child_sequence,
                };
                if !super::wait::pending_wait(tx, attempt, &child)? {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    pub fn script_approval_requested(
        &self,
        child: &rustx_transcript::tools::types::ToolInvocationId,
    ) -> Result<bool, StoreError> {
        let key = super::journal::reference::native_approval_key(child);
        self.read_transaction(|tx| Ok(super::journal::terminal_sequence(tx, &key)?.is_some()))
    }

    /// Reads exactly one transition. A missing revision inside the head is corruption.
    pub fn script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        revision: u64,
    ) -> Result<Option<String>, StoreError> {
        Ok(self.script_transitions(owner, revision, 1)?.pop())
    }

    /// Pages stop after 16 records or 256 KiB, except for a single large record.
    pub fn script_transition_page(
        &self,
        owner: &ToolCallOccurrenceRef,
        first: u64,
    ) -> Result<Vec<String>, StoreError> {
        self.script_transitions(owner, first, 16)
    }

    fn script_transitions(
        &self,
        owner: &ToolCallOccurrenceRef,
        first: u64,
        limit: u64,
    ) -> Result<Vec<String>, StoreError> {
        let key = encode(owner, KIND)?;
        self.read_transaction(|tx| {
            let error = |e| sql_error("read script transition", &e);
            let mut statement = tx
                .prepare_cached(
                    "SELECT seq, content FROM documents WHERE scope=rustx_conversation_row() AND kind=?1 AND key=?2 AND seq>=?3 ORDER BY seq LIMIT ?4",
                )
                .map_err(error)?;
            let mut rows = statement
                .query(rusqlite::params![KIND, key, first, limit])
                .map_err(error)?;
            let mut page = Vec::new();
            let mut bytes = 0;
            while let Some(row) = rows.next().map_err(error)? {
                let expected = first + page.len() as u64;
                if row.get::<_, u64>(0).map_err(error)? != expected {
                    return Err(storage("missing script transition"));
                }
                let content = row.get_ref(1).map_err(error)?.as_str()
                    .map_err(|_| storage("invalid script transition"))?;
                bytes += content.len();
                if !page.is_empty() && bytes > 256 * 1024 {
                    break;
                }
                page.push(content.to_owned());
                if bytes >= 256 * 1024 {
                    break;
                }
            }
            Ok(page)
        })
    }

    /// Atomically append all content chunks and their final record at the expected revision. A false result means a wait settled
    /// before the park transaction acquired ownership.
    pub fn commit_script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        expected: u64,
        revisions: Vec<String>,
        park: Option<ParkDependencies>,
    ) -> Result<bool, StoreError> {
        let key = encode(owner, KIND)?;
        let assistant = owner.assistant_message_id.clone();
        self.write_batch(move |tx| {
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
                let seq = expected.checked_add(index as u64).ok_or(StoreError::SequenceExhausted)?;
                if tx.execute(
                    "INSERT INTO documents(scope,kind,key,seq,content)
                     SELECT rustx_conversation_row(),?1,?2,?3+1,?4
                     WHERE ?3=(SELECT seq FROM documents
                               WHERE scope=rustx_conversation_row() AND kind=?1 AND key=?2
                               ORDER BY seq DESC LIMIT 1)",
                    rusqlite::params![KIND,key,seq,transition],
                ).map_err(|e|sql_error("append script transition",&e))? != 1 {
                    return Err(storage("stale Code Mode controller"));
                }
            }
            tx.execute(
                "UPDATE conversations SET interrupted_runs=0
                 WHERE id=rustx_conversation_row() AND interrupted_runs<>0 AND task->>'$.assistant'=?1",
                [assistant.as_str()],
            ).map_err(|e|sql_error("record script progress",&e))?;
            Ok(true)
        })
    }
}

pub(super) fn complete(
    tx: &rusqlite::Connection,
    call: &str,
    owner: &ToolCallOccurrenceRef,
) -> Result<Option<crate::script::Handover>, StoreError> {
    let grant: Option<String> = tx
        .query_row(
            "DELETE FROM tasks WHERE conversation_id=rustx_conversation_row()
         AND kind='foreground_call' AND task_key=?1 RETURNING record->1",
            [call],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| sql_error("release Code Mode tool", &e))?;
    let Some(grant) = grant else { return Ok(None) };
    let Some(crate::work::ToolResume::Rejoin { tool, binding }) =
        super::decode(&grant, "script grant")?
    else {
        return Ok(None);
    };
    tx.execute(
        "DELETE FROM documents WHERE scope=rustx_conversation_row() AND kind=?1 AND key=?2",
        rusqlite::params![KIND, encode(owner, KIND)?],
    )
    .map_err(|e| sql_error("retire script", &e))?;
    Ok(Some(crate::script::Handover {
        principal: tool.principal,
        binding,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use rustx_transcript::message::types::ContentBlockIndex;
    use rustx_transcript::tools::types::ToolInvocationId;

    fn start_script(store: Session) -> (Session, ToolCallOccurrenceRef, Admission) {
        use crate::sqlite::test_support::{envelope, progress_request_snapshot, response_start};
        use rustx_events::types::RuntimeEvent;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, MessageBlock,
        };
        use rustx_transcript::tools::types::{
            CODE_MODE_TOOL_ID, ToolCall, ToolInvocation, ToolInvocationMode,
        };

        store.initialize(&[]).unwrap();
        let attempt = response_start(&store, "script");
        store.claim_interruption(&attempt, 0, 1, None).unwrap();
        let mut request = progress_request_snapshot(
            attempt.as_str(),
            "1",
            0,
            store.load_head().unwrap().revision,
            vec![],
        );
        crate::sqlite::bounded_work_tests::freeze_native_input(&store, &mut request);
        store
            .advance_turn(&attempt, 1, crate::TurnStep::Start)
            .unwrap();
        store
            .commit_model_turn_start(&[], &request, chrono::Utc::now())
            .unwrap();
        let event = |event| {
            let mut e = envelope(store.conversation_id(), "", Some(attempt.clone()), event);
            e.turn_id = Some(request.identity.turn.clone());
            e
        };
        store
            .append_fixture_event(event(RuntimeEvent::ModelRequestCompleted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                    identity: request.identity.clone(),
                },
                request_id: request.request_id.clone(),
                finish_reason: rustx_transcript::model::finish::ModelFinishReason::ToolCalls,
                usage: None,
                generation: None,
            }))
            .unwrap();
        assert_eq!(
            store
                .dispatch_state(None)
                .unwrap()
                .task
                .unwrap()
                .interrupted_runs,
            0
        );
        let call = ToolCall {
            id: rustx_identity::ToolCallId::new("script"),
            tool_id: rustx_identity::ToolId::new(CODE_MODE_TOOL_ID),
            name: "codemode".into(),
            arguments: serde_json::json!({"code":"return 1"}),
            arguments_error: None,
        };
        let id = request.provisional_message_id.clone();
        let owner = ToolCallOccurrenceRef::new(id.clone(), ContentBlockIndex::new(0));
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: id.clone(),
                    content: vec![AssistantContentBlock::ToolCall(call.clone())],
                }),
                event(RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: id,
                }),
            )
            .unwrap();
        let admission = Admission {
            attempt: attempt.clone(),
            tool: crate::work::ToolIntent {
                principal: rustx_identity::AgentId::new("root"),
                turn: 1,
                invocation: ToolInvocation {
                    id: ToolInvocationId::Agent { call_id: call.id },
                    tool_id: call.tool_id,
                    tool_name: call.name,
                    mode: ToolInvocationMode::Foreground,
                    arguments: call.arguments,
                },
            },
            binding: "original".into(),
        };
        store
            .start_resumable_tool(&owner, admission.clone())
            .unwrap();
        assert!(!store.script_parked(&owner, &attempt).unwrap());
        let call = admission.tool.invocation.id.canonical_call_id().unwrap();
        store
            .begin_script(&owner, &attempt, call, r#"{"Start":{}}"#.into())
            .unwrap();
        (store, owner, admission)
    }

    #[test]
    fn parked_script_keeps_its_restart_budget_until_the_wait_settles() {
        use crate::sqlite::test_support::success_result;
        use crate::wait::{Observation, ObservationClaims, WaitOwner};
        let (store, owner, admission) = start_script(crate::sqlite::test_support::store());
        let attempt = admission.attempt;
        let resume = || {
            let selection = store.dispatch_state(None).unwrap();
            let task = selection.task.unwrap();
            matches!(
                task.claim(
                    &store,
                    &admission.tool.principal,
                    &rustx_transcript::runtime::types::SystemClock,
                    selection.next_attempt
                )
                .unwrap(),
                Some(crate::claim::Ready {
                    action: crate::claim::Action::Tools(_),
                    ..
                })
            )
        };
        assert!(resume());
        let wait = WaitOwner {
            attempt: attempt.clone(),
            invocation: ToolInvocationId::Programmatic {
                parent: owner.clone(),
                attempt_id: attempt.clone(),
                child_sequence: 1,
            },
            direct: None,
        };
        store
            .register_observation(
                &wait,
                Observation::Agent {
                    target: None,
                    activations: vec![],
                    start: ObservationClaims::default(),
                },
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        assert!(
            store
                .commit_script_transition(
                    &owner,
                    1,
                    vec![r#"{"Park":[1]}"#.into()],
                    Some(ParkDependencies {
                        attempt: attempt.clone(),
                        children: vec![wait.invocation.clone()]
                    })
                )
                .unwrap()
        );
        for _ in 0..6 {
            assert!(resume());
            assert_eq!(
                store
                    .dispatch_state(None)
                    .unwrap()
                    .task
                    .unwrap()
                    .interrupted_runs,
                0
            );
        }
        store
            .settle_observation(&wait, &success_result("done"), None)
            .unwrap();
        for _ in 0..4 {
            assert!(resume());
        }
        assert!(!resume());
        assert!(store.dispatch_state(None).unwrap().task.is_none());
    }

    #[test]
    fn stale_controller_and_missing_wait_cannot_advance_the_reopened_frontier() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let id = rustx_identity::ConversationId::generate();
        let (store, owner, admission) = start_script(Session::open(id.clone(), &path).unwrap());
        let attempt = admission.attempt.clone();
        let child = ToolInvocationId::Programmatic {
            parent: owner.clone(),
            attempt_id: attempt.clone(),
            child_sequence: 1,
        };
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
        let store = Session::open(id, &path).unwrap();
        assert!(
            store
                .commit_script_transition(&owner, 1, vec!["{}".into()], None)
                .is_err()
        );
        assert_eq!(store.script_transition(&owner, 2).unwrap(), Some(payload));
        assert_eq!(store.script_transition(&owner, 3).unwrap(), None);
        let rows = (0..20)
            .map(|id| serde_json::json!({"id":id}).to_string())
            .collect::<Vec<_>>();
        store
            .commit_script_transition(&owner, 2, rows.clone(), None)
            .unwrap();
        assert_eq!(store.script_transition_page(&owner, 1).unwrap().len(), 1);
        assert_eq!(store.script_transition_page(&owner, 2).unwrap().len(), 1);
        assert_eq!(store.script_transition_page(&owner, 3).unwrap(), rows[..16]);
        assert_eq!(
            store.script_transition_page(&owner, 19).unwrap(),
            rows[16..]
        );
        let call = admission.tool.invocation.id.canonical_call_id().unwrap();
        assert!(
            store
                .begin_script(&owner, &admission.attempt, call, "{}".into())
                .is_err()
        );
        let connection = store.lock().unwrap();
        connection
            .execute("DELETE FROM documents WHERE kind='code_mode' AND seq=4", [])
            .unwrap();
        drop(connection);
        assert!(store.script_transition_page(&owner, 3).is_err());
        assert!(store.script_transition(&owner, 4).is_err());
        assert!(
            store
                .commit_script_transition(&owner, 3, vec!["{}".into()], None)
                .is_err()
        );

        store
            .lock()
            .unwrap()
            .execute_batch(
                "DELETE FROM documents WHERE kind='code_mode';
             DELETE FROM tasks WHERE kind='foreground_call';",
            )
            .unwrap();
        assert!(store.script_transition(&owner, 1).unwrap().is_none());
        assert!(
            store
                .begin_script(&owner, &admission.attempt, call, "{}".into())
                .is_err()
        );
        assert!(
            store
                .commit_script_transition(&owner, 22, vec!["{}".into()], None)
                .is_err()
        );
    }
}
