use crate::sqlite::journal::persist_event_tx;
use crate::sqlite::observation::tests::inspection::{
    inspection_assistant, inspection_request, inspection_result,
};
use crate::sqlite::request::configuration;
use crate::sqlite::request::snapshot::{
    REQUEST_SNAPSHOT_READ_WORK, encode_snapshot, load_request_snapshot_bounded,
    require_started_request_tx, stored_snapshot_digest,
};
use crate::sqlite::test_support::{assert_projection_receipt_head, observation_projection_input};
use crate::sqlite::test_support::{
    commit_original_tool_result, derived_enrichment_proposal, member_completed_lineage,
    original_success_tool_result,
};
use rustx_identity::ToolId;
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{ToolCall, ToolExecutionResult};
mod auxiliary_writer;
#[cfg(unix)]
pub(super) mod branch_crash;
mod executor_wait;
mod fork_transcript_scaling;
mod optional_layout;
mod presentation_cancellation;
mod writer_recovery;

use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::*;

use crate::stream::{PublicationFrame, PublicationPayload, PublicationStreamStart};
use chrono::Utc;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{
    AttemptId, ConversationId, EventId, MessageId, PublicationStreamId, ToolCallId, TurnId,
};
use rustx_transcript::message::types::AssistantMessageBlock;
use rustx_transcript::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use std::sync::Arc;

use crate::sqlite::test_support::*;

mod attempt_start_tests {
    use super::*;
    include!("attempt_start_tests.rs");
}

mod event_insert_tests {
    use super::*;
    include!("event_insert_tests.rs");
}

mod append_facts_tests {
    use super::*;
    include!("append_facts_tests.rs");
}

pub mod observation_response_tests {
    use super::*;
    include!("observation_response_tests.rs");
}

mod final_settlement_tests {
    use super::*;
    include!("final_settlement_tests.rs");
}

mod request_configuration_tests {
    use super::*;
    include!("request/configuration_tests.rs");
}

fn stored_input_digest(connection: &Connection, request: &rustx_identity::RequestId) -> String {
    connection
        .query_row(
            "SELECT content->>'$.input_digest' FROM documents WHERE kind='request' AND key=?1",
            [request.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

include!("observation_statistics_history_tests.rs");
include!("observation_occupancy_tests.rs");

#[test]
fn tree_fork_serves_a_client_head_cut_after_the_head_advances() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = ConversationId::generate();
    let store = Session::open(parent.clone(), &path).unwrap();
    store
        .initialize(&[user_message("m1", "one"), user_message("m2", "two")])
        .unwrap();
    let head = store.observation_read_cut().unwrap();
    let lineage = store.read_lineage_cut(head.surface_revision).unwrap();
    store
        .append_canonical(&user_message("m3", "three"))
        .unwrap();
    assert!(
        store
            .observation_entry_cut(
                &crate::reading::EntryReadCut {
                    conversation_id: parent.clone(),
                    through: head.read.through,
                },
                None
            )
            .is_ok()
    );

    let child = ConversationId::generate();
    Session::create_fork(&path, &child, &lineage, 2).unwrap();
    let fork = Session::open_bound_existing(
        child.clone(),
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let advertised = fork
        .read_window_headers(&crate::reading::ConversationWindowAt::Latest, 32)
        .unwrap()
        .cut;
    assert!(advertised.read.through >= head.read.through);
    fork.append_canonical(&user_message("m4", "four")).unwrap();
    let requested = crate::reading::EntryReadCut {
        conversation_id: child.clone(),
        through: advertised.read.through,
    };
    let cut = fork.observation_entry_cut(&requested, None);
    assert!(
        cut.is_ok(),
        "a tree node must keep serving the entry cut its history advertised: {cut:?}"
    );
}

#[test]
fn fork_anchor_and_input_commit_or_roll_back_together() {
    use crate::sqlite::tree::BranchCommit::Fixture;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    let selected = user_message("m2", "two");
    store
        .initialize(&[user_message("m1", "one"), selected.clone()])
        .unwrap();
    let head = store.observation_read_cut().unwrap();
    let anchor = store
        .read_branch_anchor(head.surface_revision, selected.id(), false)
        .unwrap();
    assert_eq!(anchor.retained, 1);
    let child = ConversationId::generate();
    let mut input = crate::sqlite::test_support::draft("edited");
    input.correlation = Some("branch-op".into());
    let mut empty = input.clone();
    empty.content.clear();
    assert!(
        Session::commit_branch(&path, &child, &anchor, Fixture(Some(Box::new(empty)))).is_err()
    );
    assert!(store.branch_child("branch-op").unwrap().is_none());
    store
        .append_canonical(&user_message("m3", "later"))
        .unwrap();
    let receipt = Session::commit_branch(
        &path,
        &child,
        &anchor,
        Fixture(Some(Box::new(input.clone()))),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        store.branch_child("branch-op").unwrap(),
        Some((child.clone(), receipt.message_id, receipt.sequence))
    );
    assert!(
        Session::commit_branch(
            &path,
            &ConversationId::generate(),
            &anchor,
            Fixture(Some(Box::new(input)))
        )
        .is_err()
    );
    let fork = Session::open_existing(child, &path).unwrap();
    assert_eq!(
        fork.observation_read_cut().unwrap().surface_revision.get(),
        1
    );
    assert!(
        fork.read_branch_anchor(head.surface_revision, selected.id(), false)
            .is_err()
    );
    let inherited = fork
        .read_branch_anchor(
            receipt.read_cut.surface_revision,
            user_message("m1", "one").id(),
            false,
        )
        .unwrap();
    assert_eq!(inherited.retained, 0);
}

#[test]
fn fork_anchor_seeks_across_long_prefixes() {
    let mut samples = Vec::new();
    for size in [32, 3200] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite");
        let store = Session::open(ConversationId::generate(), &path).unwrap();
        let messages: Vec<_> = (0..size)
            .map(|n| user_message(&format!("m{n}"), "prompt"))
            .collect();
        store.initialize(&messages).unwrap();
        let mut source = store;
        for depth in 0..=2 {
            let head = source.observation_read_cut().unwrap();
            let index = usize::try_from(size - depth - 1).unwrap();
            let mut selected = None;
            for _ in 0..2 {
                source.begin_query_work();
                let anchor = source
                    .read_branch_anchor(head.surface_revision, messages[index].id(), false)
                    .unwrap();
                let work = source.finish_query_work();
                assert_eq!(anchor.retained, size - depth - 1);
                samples.push(work.values().map(|value| value.2).sum::<i64>());
                selected = Some(anchor);
            }
            if depth < 2 {
                let child = ConversationId::generate();
                Session::commit_branch(
                    &path,
                    &child,
                    &selected.unwrap(),
                    crate::sqlite::tree::BranchCommit::Fixture(None),
                )
                .unwrap();
                source = Session::open_existing(child, &path).unwrap();
            }
        }
    }
    eprintln!("branch anchor SQLite steps (32 and 3200 at depth 0, 1, 2 cold/warm) {samples:?}");
    let (short, long) = samples.split_at(samples.len() / 2);
    for (small, large) in short.iter().zip(long) {
        assert!(*large <= small * 2);
    }
}

#[test]
fn fork_hook_reservation_is_unique_and_not_a_receipt() {
    use crate::sqlite::tree::BranchCommit::Reserve;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    let selected = user_message("m1", "one");
    store.initialize(std::slice::from_ref(&selected)).unwrap();
    let head = store.observation_read_cut().unwrap();
    let anchor = store
        .read_branch_anchor(head.surface_revision, selected.id(), false)
        .unwrap();
    let reserve = |id: &ConversationId| {
        Session::commit_branch(&path, id, &anchor, Reserve("hook-operation".into()))
    };
    let child = ConversationId::generate();
    assert!(reserve(&child).unwrap().is_none());
    assert!(store.branch_child("hook-operation").unwrap().is_none());
    assert!(reserve(&ConversationId::generate()).is_err());
    let fork = Session::open_bound_existing(
        child.clone(),
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let mut input = crate::sqlite::test_support::draft("edited");
    input.correlation = Some("hook-operation".into());
    let accepted = fork.accept_inbound(input).unwrap();
    fork.adopt_pending_batch(accepted.sequence, None).unwrap();
    assert_eq!(
        store.branch_child("hook-operation").unwrap(),
        Some((child, accepted.message_id, accepted.sequence))
    );
    let failed = ConversationId::generate();
    let attempt = |id: &ConversationId| {
        Session::commit_branch(&path, id, &anchor, Reserve("failed-hook".into()))
    };
    attempt(&failed).unwrap();
    Session::retire_unowned_conversation(&path, &failed).unwrap();
    assert!(attempt(&ConversationId::generate()).is_err());
    assert!(store.branch_child("failed-hook").unwrap().is_none());
    assert_eq!(store.load_pending().unwrap(), []);
}
