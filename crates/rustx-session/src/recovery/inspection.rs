//! Test snapshots from actual durable facts on either side of attachment.
use super::{RuntimeClock, RuntimeEvent, StoreError, ToolCallId, ToolExecutionId};
use crate::work::OpenWork;
use rustx_identity::{AttemptId, PublicationStreamId, SubagentId};

#[derive(Debug)]
pub struct Attachment {
    pub before: OpenWork,
    pub pending_before: u64,
    pub publications: Vec<crate::stream::PublicationStreamStart>,
    pub committed: Changes,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub repaired_tool_results: Vec<ToolCallId>,
    pub attempt_terminal: Option<AttemptId>,
    pub background_terminals: Vec<ToolExecutionId>,
    pub subagent_terminals: Vec<SubagentId>,
    pub discarded_publications: Vec<PublicationStreamId>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

pub fn recover(store: &crate::Session, clock: &dyn RuntimeClock) -> Result<Attachment, StoreError> {
    inspect(store, clock, false)
}

pub fn inspect(
    store: &crate::Session,
    clock: &dyn RuntimeClock,
    is_root: bool,
) -> Result<Attachment, StoreError> {
    let before = store.open_work()?;
    let publications = store.load_unsettled_publication_streams()?;
    let cut = store.observation_read_cut()?.read;
    super::attach(store, clock, &[], is_root)?;
    assert_eq!(store.load_unsettled_publication_streams()?, []);
    let mut committed = Changes {
        discarded_publications: publications.iter().map(|p| p.stream_id.clone()).collect(),
        ..Changes::default()
    };
    for entry in store
        .read_events(
            Some(cut.journal),
            usize::try_from(i64::MAX).unwrap_or(usize::MAX),
        )?
        .events
    {
        match entry.event {
            RuntimeEvent::ToolMessageCommitted { tool_call_id, .. } => {
                committed.repaired_tool_results.push(tool_call_id);
            }
            RuntimeEvent::AttemptCancelled { attempt_id, .. }
            | RuntimeEvent::AttemptFailed { attempt_id, .. } => {
                assert!(committed.attempt_terminal.replace(attempt_id).is_none());
            }
            RuntimeEvent::BackgroundTerminalPublished { execution_id, .. } => {
                committed.background_terminals.push(execution_id);
            }
            RuntimeEvent::SubagentTerminalPublished { subagent_id, .. }
            | RuntimeEvent::SubagentTerminalSettled { subagent_id, .. } => {
                committed.subagent_terminals.push(subagent_id);
            }
            _ => {}
        }
    }
    Ok(Attachment {
        before,
        pending_before: cut.pending_total,
        publications,
        committed,
    })
}
