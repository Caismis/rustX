//! Session-wide Job handle allocation.

use super::{SqliteConversationStore, execution_of, next};
use crate::sqlite::test_support::envelope;
use crate::{CanonicalStore, ConversationStoreError, JournalStore};
use crate::{LineageSeed, reading::InheritedAddresses};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::runtime::identity::{ConversationId, JobId, ToolCallId, ToolExecutionId, ToolId};
use rustx_types::tools::types::ToolInvocationId;

fn open(id: &ConversationId, path: &std::path::Path) -> SqliteConversationStore {
    let store = SqliteConversationStore::open(id.clone(), path).unwrap();
    store.initialize(&[]).unwrap();
    store
}

fn fact(execution: &ToolExecutionId, job_id: JobId) -> RuntimeEvent {
    RuntimeEvent::BackgroundExecutionCommitted {
        execution_id: execution.clone(),
        job_id,
        invocation_id: ToolInvocationId::Agent {
            call_id: ToolCallId::new(format!("call-{execution}")),
        },
        tool_id: ToolId::new("tool-bash"),
        tool_name: "bash".into(),
    }
}

fn commit(store: &SqliteConversationStore) -> Result<JobId, ConversationStoreError> {
    let conversation = store.conversation_id.clone();
    let execution = ToolExecutionId::generate();
    let committed = store.append_background_ownership(Box::new(move |job_id| {
        envelope(
            &conversation,
            &format!("background-committed-event:{execution}"),
            None,
            fact(&execution, job_id),
        )
    }))?;
    let RuntimeEvent::BackgroundExecutionCommitted { job_id, .. } = committed.event else {
        unreachable!()
    };
    Ok(job_id)
}

fn resolves(store: &SqliteConversationStore, job: JobId) -> bool {
    store
        .read_transaction(|transaction| super::execution_of(transaction, job))
        .unwrap()
        .is_some()
}

#[test]
fn conversations_in_one_session_share_one_monotonic_allocator_across_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.sqlite");
    let (parent_id, child_id) = (ConversationId::generate(), ConversationId::generate());
    let parent = open(&parent_id, &path);
    let child = open(&child_id, &path);
    assert_eq!(super::frontier(&parent.lock().unwrap()).unwrap(), None);
    let first = commit(&parent).unwrap();
    let second = commit(&child).unwrap();
    let third = commit(&parent).unwrap();
    assert_eq!([first, second, third].map(JobId::get), [1000, 1001, 1002]);
    // A handle resolves only in the Conversation that owns it.
    assert!(resolves(&parent, first) && !resolves(&child, first));
    assert!(resolves(&child, second) && !resolves(&parent, second));
    drop((parent, child));

    let parent = SqliteConversationStore::open(parent_id, &path).unwrap();
    assert_eq!(
        super::frontier(&parent.lock().unwrap()).unwrap(),
        Some(third)
    );
    assert_eq!(commit(&parent).unwrap().get(), 1003);
    assert!(resolves(&parent, first));

    // An independent Session reuses the same decimal for its own Job.
    let other = open(
        &ConversationId::generate(),
        &directory.path().join("other.sqlite"),
    );
    assert_eq!(commit(&other).unwrap(), JobId::FIRST);
}

#[test]
fn simultaneous_owners_never_receive_the_same_handle() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.sqlite");
    let stores: Vec<_> = (0..4)
        .map(|_| std::sync::Arc::new(open(&ConversationId::generate(), &path)))
        .collect();
    let threads: Vec<_> = stores
        .iter()
        .cloned()
        .map(|store| {
            std::thread::spawn(move || (0..16).map(|_| commit(&store).unwrap()).collect::<Vec<_>>())
        })
        .collect();
    let mut handles: Vec<u64> = threads
        .into_iter()
        .flat_map(|thread| thread.join().unwrap())
        .map(JobId::get)
        .collect();
    handles.sort_unstable();
    assert_eq!(handles, (1000..1064).collect::<Vec<_>>());
}

#[test]
fn a_refused_commit_consumes_no_handle_and_duplicates_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.sqlite");
    let id = ConversationId::generate();
    let store = open(&id, &path);
    let wrong = id.clone();
    let execution = ToolExecutionId::generate();
    let error = store
        .append_background_ownership(Box::new(move |_| {
            envelope(
                &wrong,
                "background-committed-event:wrong",
                None,
                fact(&execution, JobId::MAX),
            )
        }))
        .unwrap_err();
    assert!(
        matches!(error, ConversationStoreError::InvalidReference(_)),
        "{error:?}"
    );
    assert_eq!(super::frontier(&store.lock().unwrap()).unwrap(), None);
    let first = commit(&store).unwrap();
    assert_eq!(first, JobId::FIRST);
    // The generic append path cannot bypass allocation, and the journal index
    // refuses a second fact naming a committed handle.
    let execution = ToolExecutionId::generate();
    let forged = envelope(&id, "forged", None, fact(&execution, first));
    assert!(store.append_event(forged).is_err());
    let second = commit(&store).unwrap();
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let reassigned = transaction
        .execute(
            "UPDATE entries SET event_json=json_set(event_json,'$.event.job_id',?1)
             WHERE event_kind='background_execution_committed' AND event_json->>'$.event.job_id'=?2",
            [first.to_string(), second.to_string()],
        )
        .unwrap_err();
    assert!(
        reassigned
            .to_string()
            .contains("entries_journal_job_handle_idx"),
        "{reassigned}"
    );
}

#[test]
fn reservations_raise_the_frontier_grow_past_five_digits_and_exhaust_explicitly() {
    let directory = tempfile::tempdir().unwrap();
    let store = open(
        &ConversationId::generate(),
        &directory.path().join("session.sqlite"),
    );
    let reserved = JobId::new(99_999).unwrap();
    super::reserve_through(&store.lock().unwrap(), reserved).unwrap();
    super::reserve_through(&store.lock().unwrap(), JobId::FIRST).unwrap();
    assert_eq!(
        super::frontier(&store.lock().unwrap()).unwrap(),
        Some(reserved)
    );
    // Reserved handles have no owner, so an inherited reference never resolves.
    assert!(!resolves(&store, reserved));
    let grown = commit(&store).unwrap();
    assert_eq!(serde_json::to_string(&grown).unwrap(), "\"100000\"");

    super::reserve_through(&store.lock().unwrap(), JobId::MAX).unwrap();
    let error = commit(&store).unwrap_err();
    assert!(
        error.to_string().contains("exhausted its Job handles"),
        "{error}"
    );
    assert_eq!(
        super::frontier(&store.lock().unwrap()).unwrap(),
        Some(JobId::MAX)
    );
    assert!(resolves(&store, grown));
}

#[test]
fn inherited_job_numbers_are_unresolvable_and_advance_the_session_allocator() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("destination.sqlite");
    let root = ConversationId::generate();
    let last = JobId::new(99_999).unwrap();
    let seed = LineageSeed::history(vec![]).with_addresses(&InheritedAddresses {
        last_job: Some(last),
        ..InheritedAddresses::default()
    });
    SqliteConversationStore::open(root.clone(), &path)
        .unwrap()
        .initialize_lineage(&seed)
        .unwrap();
    let fork = SqliteConversationStore::open(root.clone(), &path).unwrap();
    let connection = fork.lock().unwrap();
    assert_eq!(execution_of(&connection, last).unwrap(), None);
    assert_eq!(next(&connection).unwrap().get(), 100_000);
    drop(connection);
    let independent = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    assert_eq!(next(&independent.lock().unwrap()).unwrap(), JobId::FIRST);
}
