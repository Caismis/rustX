//! Connection-owner regressions: writer busy waits and presentation-read cancellation.

use crate::sqlite::journal::persist_event_tx;
use crate::sqlite::observation::tests::inspection::{
    inspection_assistant, inspection_request, inspection_result,
};
use crate::sqlite::request::configuration;
use crate::sqlite::request::snapshot::{
    REQUEST_SNAPSHOT_READ_WORK, encode_snapshot, load_request_snapshot_bounded,
    require_started_request_tx, require_started_request_with_validation, stored_snapshot_digest,
};
use crate::sqlite::test_support::{assert_projection_receipt_head, observation_projection_input};
use crate::sqlite::test_support::{
    commit_original_tool_result, derived_enrichment_proposal, member_completed_lineage,
    original_success_tool_result,
};
use rustx_types::model::finish::ModelFinishReason;
use rustx_types::runtime::identity::ToolId;
use rustx_types::runtime::types::CancellationReason;
use rustx_types::tools::types::{ToolCall, ToolExecutionResult};
mod auxiliary_writer;
mod executor_wait;
mod fork_transcript_scaling;
mod optional_layout;
mod presentation_cancellation;
mod writer_recovery;

use crate::ConversationStore;
use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::*;
use crate::{
    CanonicalStore, JournalStore, ObservationStore, ProjectionStore, PublicationStore, RequestStore,
};
use chrono::Utc;
use rustx_publication::{PublicationFrame, PublicationPayload, PublicationStreamStart};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::AssistantMessageBlock;
use rustx_types::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_types::runtime::identity::{
    AttemptId, ConversationId, EventId, MessageId, PublicationStreamId, ToolCallId, TurnId,
};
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

fn stored_input_digest(
    connection: &Connection,
    request: &rustx_types::runtime::identity::RequestId,
) -> String {
    connection.query_row(
        "SELECT content->>'$.input_digest' FROM document_revisions WHERE kind='request' AND key=?1",
        [request.as_str()],
        |row| row.get(0),
    ).unwrap()
}

include!("observation_statistics_history_tests.rs");
include!("observation_occupancy_tests.rs");

use crate::InboxStore;

#[test]
fn tree_fork_serves_a_client_head_cut_after_the_head_advances() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = ConversationId::generate();
    let store = SqliteConversationStore::open(parent.clone(), &path).unwrap();
    store
        .initialize(&[user_message("m1", "one"), user_message("m2", "two")])
        .unwrap();
    let head = store.observation_read_cut().unwrap();
    let lineage = store.read_lineage_cut(head.surface_revision).unwrap();
    // Control: a plain conversation keeps serving the head cut it advertised
    // before the next canonical append.
    store
        .append_canonical(&user_message("m3", "three"))
        .unwrap();
    assert!(
        store
            .observation_entry_cut(&crate::reading::EntryReadCut {
                conversation_id: parent.clone(),
                through: head.read.through,
            })
            .is_ok()
    );

    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &lineage, 2).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child.clone(),
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    // What the server's own `session/history` latest window advertises as the
    // entry cut for every message block in this tree node.
    let advertised = fork
        .read_window_headers(&crate::reading::ConversationWindowAt::Latest, 32)
        .unwrap()
        .cut;
    assert!(advertised.read.through >= head.read.through);
    // The node's first user prompt advances its head past the inherited prefix.
    fork.append_canonical(&user_message("m4", "four")).unwrap();
    let requested = crate::reading::EntryReadCut {
        conversation_id: child.clone(),
        through: advertised.read.through,
    };
    let cut = fork.observation_entry_cut(&requested);
    assert!(
        cut.is_ok(),
        "a tree node must keep serving the entry cut its history advertised: {cut:?}"
    );
}
