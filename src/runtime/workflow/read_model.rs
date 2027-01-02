//! Native, process-local Workflow read authority. No journal input or executor retention.
//!
//! Mutations and revision installation commit under this leaf mutex. Readers
//! copy one coherent cut; wakeups carry no state and run after unlocking.
//! Complete replacement cuts may coalesce native revisions without creating
//! gaps in Runtime replay. Workflow revision is neither a Journal sequence nor
//! a Runtime cursor.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::runtime::identity::{SubagentId, ToolCallId};
use rustx_transcript::runtime::workflow::read_model::{WorkflowNodeKind, WorkflowWait};
use {
    super::WorkflowNodeProgram,
    rustx_transcript::runtime::workflow::{
        WorkflowBlockInstance, WorkflowExecutionOutcome, WorkflowId, WorkflowLoopExit,
        WorkflowNodeInstance, WorkflowRunId,
    },
};

pub const MAX_PROJECTED_RUNS: usize = 8;
pub const MAX_PROJECTED_INSTANCES: usize = 512;
pub const MAX_PROJECTED_FINISHED: usize = 128;
pub const MAX_PROJECTED_RUN_BYTES: usize = 256 * 1024;
pub const MAX_WORKFLOW_CUTS: usize = 128;
pub const MAX_WORKFLOW_CUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowRevision(pub u64);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowSnapshot {
    pub revision: WorkflowRevision,
    pub runs: Vec<WorkflowRunView>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub omitted_runs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowRunView {
    pub deadline: Option<rustx_transcript::runtime::workflow::WorkflowDeadline>,
    pub id: WorkflowRunId,
    pub workflow_id: WorkflowId,
    pub program_digest: String,
    pub resource_revision: crate::runtime::identity::RuntimeResourceRevision,
    pub tool_call_id: Option<ToolCallId>,
    pub state: WorkflowState,
    pub instances: Vec<WorkflowInstanceView>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub omitted_instances: u64,
    pub steps_consumed: usize,
    pub steps_max: usize,
    pub agents_consumed: usize,
    pub model_calls_consumed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub enum WorkflowState {
    Pending,
    Running,
    Waiting { reason: WorkflowWait },
    Draining,
    Settled { outcome: WorkflowExecutionOutcome },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BashDeadlineSource {
    Command,
    Host,
    Ancestor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BashDeadline {
    pub source: BashDeadlineSource,
    pub effective_millis: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowInstanceView {
    /// One-based run admission order. Block rows have no ordinal. Retained
    /// nodes keep their position when earlier finished nodes are evicted.
    pub admission: Option<usize>,
    pub block: WorkflowBlockInstance,
    pub node: Option<String>,
    pub visit: Option<u32>,
    pub kind: WorkflowNodeKind,
    pub state: WorkflowState,
    pub child: Option<SubagentId>,
    /// Exact read-only child identity; never grants durable Agent controls.
    pub child_agent_id: Option<crate::runtime::identity::AgentId>,
    pub invocation: Option<rustx_transcript::tools::types::ToolInvocationId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bash_deadline: Option<BashDeadline>,
    pub tool_id: Option<crate::runtime::identity::ToolId>,
    /// Logical Auxiliary identity only; prompts and output stay with their owners.
    pub auxiliary_call_id: Option<crate::runtime::identity::AuxiliaryCallId>,
    pub interaction: Option<rustx_events::runtime::interaction::InteractionRef>,
    pub iteration: Option<u32>,
    pub iterations_max: Option<u32>,
    pub loop_exit: Option<WorkflowLoopExit>,
    pub checks_passed: Option<bool>,
}

impl WorkflowInstanceView {
    fn new(block: WorkflowBlockInstance, node: Option<String>, kind: WorkflowNodeKind) -> Self {
        Self {
            admission: None,
            block,
            visit: node.as_ref().map(|_| 0),
            node,
            kind,
            state: WorkflowState::Running,
            child: None,
            child_agent_id: None,
            invocation: None,
            bash_deadline: None,
            tool_id: None,
            auxiliary_call_id: None,
            interaction: None,
            iteration: None,
            iterations_max: None,
            loop_exit: None,
            checks_passed: None,
        }
    }

    pub(super) fn started(node: &WorkflowNodeInstance, program: &WorkflowNodeProgram) -> Self {
        let kind = match program {
            WorkflowNodeProgram::ReadContent { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::ReadContent
            }
            WorkflowNodeProgram::Template { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Template
            }
            WorkflowNodeProgram::List { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::List
            }
            WorkflowNodeProgram::Aggregate { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Aggregate
            }
            WorkflowNodeProgram::Model(model) if !model.classes.is_empty() => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Classifier
            }
            WorkflowNodeProgram::Agent(_) => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Agent
            }
            WorkflowNodeProgram::Model(_) => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Model
            }
            WorkflowNodeProgram::Tool { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Tool
            }
            WorkflowNodeProgram::Branch { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Branch
            }
            WorkflowNodeProgram::Start => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Start
            }
            WorkflowNodeProgram::Review { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Review
            }
            WorkflowNodeProgram::Loop { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Loop
            }
            WorkflowNodeProgram::Iteration { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Iteration
            }
            WorkflowNodeProgram::LoopEnd => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::LoopEnd
            }
            WorkflowNodeProgram::Assigner { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Assigner
            }
            WorkflowNodeProgram::Return { .. } => {
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Return
            }
        };
        let mut view = Self::new(node.block.clone(), Some(node.node.clone()), kind);
        view.visit = Some(node.visit);
        if let WorkflowNodeProgram::Loop { loop_count, .. } = program {
            view.iterations_max = Some(*loop_count);
        }
        view
    }
}

type PublicationObserver = Arc<dyn Fn(Vec<Arc<WorkflowSnapshot>>, u64) + Send + Sync>;
struct PublicationDelivery {
    observer: PublicationObserver,
    revision: WorkflowRevision,
}

#[derive(Clone)]
pub struct WorkflowReadModel {
    conversation_id: crate::runtime::identity::ConversationId,
    state: Arc<Mutex<NativeReadState>>,
    wake: tokio::sync::watch::Sender<()>,
    publication: Arc<Mutex<Option<PublicationDelivery>>>,
}
impl std::fmt::Debug for WorkflowReadModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowReadModel").finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct NativeReadState {
    current: Arc<WorkflowSnapshot>,
    cuts: std::collections::VecDeque<(Arc<WorkflowSnapshot>, usize)>,
    bytes: usize,
}

impl WorkflowReadModel {
    /// Constructs an empty process-owned read model for one conversation.
    #[must_use]
    pub fn new(conversation_id: crate::runtime::identity::ConversationId) -> Self {
        Self {
            conversation_id,
            state: Arc::new(Mutex::new(NativeReadState::default())),
            wake: tokio::sync::watch::Sender::new(()),
            publication: Arc::new(Mutex::new(None)),
        }
    }
}

impl WorkflowReadModel {
    pub(crate) fn install_publication_observer(&self, observer: PublicationObserver) {
        *self
            .publication
            .lock()
            .expect("Workflow publication observer") = Some(PublicationDelivery {
            observer,
            revision: WorkflowRevision(0),
        });
    }
    pub(crate) fn publish_committed(&self, sequence: u64) {
        let mut publication = self
            .publication
            .lock()
            .expect("Workflow publication observer");
        if let Some(delivery) = publication.as_mut() {
            let cuts = self.source_cuts_after(delivery.revision);
            if let Some(last) = cuts.last() {
                delivery.revision = last.revision;
            }
            (delivery.observer)(cuts, sequence);
        }
    }
    /// Copies one coherent native cut.
    ///
    /// # Panics
    /// Panics if a prior native mutation poisoned the leaf state mutex.
    #[must_use]
    pub fn snapshot(&self) -> WorkflowSnapshot {
        self.state
            .lock()
            .expect("Workflow read state")
            .current
            .as_ref()
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn cuts_after(&self, revision: WorkflowRevision) -> Vec<WorkflowSnapshot> {
        self.source_cuts_after(revision)
            .into_iter()
            .map(|cut| cut.as_ref().clone())
            .collect()
    }

    pub(crate) fn source_cuts_after(
        &self,
        revision: WorkflowRevision,
    ) -> Vec<Arc<WorkflowSnapshot>> {
        let state = self.state.lock().expect("Workflow read state");
        let cuts: Vec<_> = state
            .cuts
            .iter()
            .filter(|(cut, _)| cut.revision > revision)
            .map(|(cut, _)| cut.clone())
            .collect();
        if cuts.is_empty() {
            vec![state.current.clone()]
        } else {
            cuts
        }
    }

    pub(crate) fn published_source_cuts_after(
        &self,
        revision: WorkflowRevision,
    ) -> Vec<Arc<WorkflowSnapshot>> {
        let publication = self
            .publication
            .lock()
            .expect("Workflow publication frontier");
        let frontier = publication.as_ref().map(|delivery| delivery.revision);
        let state = self.state.lock().expect("Workflow read state");
        let mut cuts: Vec<_> = state
            .cuts
            .iter()
            .filter(|(cut, _)| {
                cut.revision > revision && frontier.is_none_or(|through| cut.revision <= through)
            })
            .map(|(cut, _)| Arc::clone(cut))
            .collect();
        if cuts.is_empty()
            && state.current.revision == revision
            && frontier.is_none_or(|through| state.current.revision <= through)
        {
            cuts.push(Arc::clone(&state.current));
        }
        cuts
    }

    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.wake.subscribe()
    }

    fn commit(&self, mutate: impl FnOnce(&mut WorkflowSnapshot) -> bool) {
        let changed = {
            let mut state = self.state.lock().expect("Workflow read state");
            if mutate(Arc::make_mut(&mut state.current)) {
                let next = state
                    .current
                    .revision
                    .0
                    .checked_add(1)
                    .expect("Workflow revision exhausted");
                Arc::make_mut(&mut state.current).revision.0 = next;
                let cut = state.current.clone();
                let bytes = serde_json::to_vec(&cut)
                    .expect("native cut serialization")
                    .len();
                state.bytes += bytes;
                state.cuts.push_back((cut, bytes));
                while state.cuts.len() > MAX_WORKFLOW_CUTS || state.bytes > MAX_WORKFLOW_CUT_BYTES {
                    let (_, bytes) = state.cuts.pop_front().expect("over capacity native cuts");
                    state.bytes -= bytes;
                }
                true
            } else {
                false
            }
        };
        if changed {
            self.wake.send_replace(());
        }
    }

    pub(super) fn register(&self, run: WorkflowRunView) {
        if run.id.conversation_id != self.conversation_id {
            return;
        }
        self.commit(|state| {
            if serde_json::to_vec(&run)
                .expect("Workflow view serialization")
                .len()
                > MAX_PROJECTED_RUN_BYTES
            {
                state.omitted_runs = state.omitted_runs.saturating_add(1);
                return true;
            }
            if state.runs.iter().any(|old| old.id == run.id) {
                return false;
            }
            if state.runs.len() == MAX_PROJECTED_RUNS {
                let index = state
                    .runs
                    .iter()
                    .position(|run| matches!(run.state, WorkflowState::Settled { .. }))
                    .unwrap_or(0);
                state.runs.remove(index);
                state.omitted_runs = state.omitted_runs.saturating_add(1);
            }
            state.runs.push(run);
            true
        });
    }

    #[cfg(test)]
    pub(crate) fn publish_run_for_test(&self, run: WorkflowRunView, sequence: u64) {
        if self
            .snapshot()
            .runs
            .iter()
            .any(|current| current.id == run.id)
        {
            let id = run.id.clone();
            self.update(&id, |current| *current = run);
        } else {
            self.register(run);
        }
        self.publish_committed(sequence);
    }

    pub(super) fn update(&self, id: &WorkflowRunId, mutate: impl FnOnce(&mut WorkflowRunView)) {
        self.commit(|state| {
            let Some(run) = state.runs.iter_mut().find(|run| &run.id == id) else {
                return false;
            };
            if matches!(run.state, WorkflowState::Settled { .. }) {
                return false;
            }
            mutate(run);
            bound(run);
            true
        });
    }

    pub(super) fn block(&self, id: &WorkflowRunId, instance: &WorkflowBlockInstance) {
        self.update(id, |run| {
            run.instances.push(WorkflowInstanceView::new(
                instance.clone(),
                None,
                rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Block,
            ));
        });
    }

    pub(super) fn node(
        &self,
        node: &WorkflowNodeInstance,
        mutate: impl FnOnce(&mut WorkflowInstanceView),
    ) {
        self.update(&node.block.run, |run| {
            if let Some(view) = run.instances.iter_mut().find(|view| {
                view.block == node.block
                    && view.node.as_ref() == Some(&node.node)
                    && view.visit == Some(node.visit)
            }) {
                mutate(view);
            }
        });
    }

    pub(super) fn draining(&self, id: &WorkflowRunId) {
        self.commit(|state| {
            let Some(run) = state.runs.iter_mut().find(|run| &run.id == id) else {
                return false;
            };
            if matches!(
                run.state,
                WorkflowState::Draining | WorkflowState::Settled { .. }
            ) {
                return false;
            }
            run.state = WorkflowState::Draining;
            true
        });
    }
}

fn bound(run: &mut WorkflowRunView) {
    loop {
        let finished = run
            .instances
            .iter()
            .filter(|node| matches!(node.state, WorkflowState::Settled { .. }))
            .count();
        if run.instances.len() <= MAX_PROJECTED_INSTANCES
            && finished <= MAX_PROJECTED_FINISHED
            && serde_json::to_vec(run)
                .expect("Workflow view serialization")
                .len()
                <= MAX_PROJECTED_RUN_BYTES
        {
            break;
        }
        let index = run
            .instances
            .iter()
            .position(|node| matches!(node.state, WorkflowState::Settled { .. }))
            .or_else(|| (!run.instances.is_empty()).then_some(0));
        let Some(index) = index else {
            break;
        };
        run.instances.remove(index);
        run.omitted_instances = run.omitted_instances.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(invocation: u64) -> WorkflowRunView {
        let mut id = rustx_transcript::runtime::workflow::test_instance("projection", "node")
            .block
            .run;
        id.invocation = invocation;
        WorkflowRunView {
            deadline: None,
            id,
            workflow_id: WorkflowId::parse("projection").unwrap(),
            program_digest: "a".repeat(64),
            resource_revision: crate::runtime::identity::RuntimeResourceRevision::new(1),
            tool_call_id: Some(ToolCallId::new("outer")),
            state: WorkflowState::Running,
            instances: vec![],
            omitted_instances: 0,
            steps_consumed: 0,
            steps_max: 4096,
            agents_consumed: 0,
            model_calls_consumed: 0,
        }
    }

    #[test]
    fn bounded_retirement_drops_records_not_execution_owners_and_rejects_stale_updates() {
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        let first = run(1).id;
        for invocation in 1..=32 {
            let view = run(invocation);
            let id = view.id.clone();
            owner.register(view);
            owner.update(&id, |run| {
                run.state = WorkflowState::Settled {
                    outcome: WorkflowExecutionOutcome::Completed,
                }
            });
        }
        let snapshot = owner.snapshot();
        assert_eq!(snapshot.runs.len(), MAX_PROJECTED_RUNS);
        let mut foreign = run(99);
        foreign.id.conversation_id = crate::runtime::identity::ConversationId::new(
            "conv_8369d697-8721-7d8d-820f-81e6bfd70ef7",
        );
        owner.register(foreign);
        assert_eq!(
            owner.snapshot(),
            snapshot,
            "foreign runs cannot enter this conversation view"
        );
        assert_eq!(snapshot.omitted_runs, 24);
        owner.update(&first, |_| panic!("evicted run cannot be mutated"));
        owner.update(&run(32).id, |_| panic!("terminal run cannot be mutated"));
        assert_eq!(snapshot, owner.snapshot());
        assert!(
            WorkflowReadModel::new(run(1).id.conversation_id)
                .snapshot()
                .runs
                .is_empty(),
            "process reopen has no execution recovery input"
        );
    }

    #[test]
    fn stale_run_block_iteration_and_visit_cannot_mutate_new_instance() {
        let owner = WorkflowReadModel::new(run(2).id.conversation_id);
        let mut node = rustx_transcript::runtime::workflow::test_instance("projection", "node");
        node.block.run = run(2).id;
        node.block.invocations = vec![0, 2];
        let mut view = run(2);
        view.instances.push(WorkflowInstanceView::new(
            node.block.clone(),
            Some(node.node.clone()),
            rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Tool,
        ));
        owner.register(view);
        let mut old_run = node.clone();
        old_run.block.run = run(1).id;
        let mut old_block = node.clone();
        old_block
            .block
            .definition
            .blocks
            .push("other-branch".into());
        let mut old_iteration = node.clone();
        old_iteration.block.invocations = vec![0, 1];
        let mut old_visit = node.clone();
        old_visit.visit = 1;
        for stale in [old_run, old_block, old_iteration, old_visit] {
            owner.node(&stale, |_| panic!("stale identity reached current row"));
        }
        assert_eq!(
            owner.snapshot().runs[0].instances[0].state,
            WorkflowState::Running
        );
        owner.node(&node, |row| row.state = WorkflowState::Draining);
        assert_eq!(
            owner.snapshot().runs[0].instances[0].state,
            WorkflowState::Draining
        );
    }

    #[test]
    fn count_bytes_and_finished_retention_are_explicit() {
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        let view = run(1);
        let id = view.id.clone();
        owner.register(view);
        owner.update(&id, |run| {
            for index in 0..4096 {
                let mut instance =
                    rustx_transcript::runtime::workflow::test_instance("projection", "node").block;
                instance.run = id.clone();
                instance.invocations = vec![0, index];
                let mut node = WorkflowInstanceView::new(
                    instance,
                    Some("node".into()),
                    rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Tool,
                );
                node.state = WorkflowState::Settled {
                    outcome: WorkflowExecutionOutcome::Completed,
                };
                run.instances.push(node);
            }
        });
        let snapshot = owner.snapshot();
        assert_eq!(snapshot.runs[0].instances.len(), MAX_PROJECTED_FINISHED);
        assert_eq!(
            snapshot.runs[0].omitted_instances,
            (4096 - MAX_PROJECTED_FINISHED) as u64
        );
        assert!(serde_json::to_vec(&snapshot.runs[0]).unwrap().len() <= MAX_PROJECTED_RUN_BYTES);
    }

    #[tokio::test]
    async fn snapshot_prepared_before_mutation_keeps_later_revision_observable() {
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        owner.register(run(1));
        let mut wake = owner.subscribe();
        let prepared = owner.snapshot();
        let (entered, gate) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let native = owner.clone();
        let task = tokio::spawn(async move {
            entered.send(()).unwrap();
            released.await.unwrap();
            native.draining(&run(1).id);
        });
        gate.await.unwrap();
        release.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(prepared.runs[0].state, WorkflowState::Running);
        wake.changed().await.unwrap();
        let current = owner.snapshot();
        assert_eq!(current.revision.0, prepared.revision.0 + 1);
        assert_eq!(current.runs[0].state, WorkflowState::Draining);
        owner.draining(&run(1).id);
        assert_eq!(
            current,
            owner.snapshot(),
            "repeated cancellation is idempotent"
        );
        owner.update(&run(1).id, |run| {
            run.state = WorkflowState::Settled {
                outcome: WorkflowExecutionOutcome::Cancelled,
            }
        });
        assert!(matches!(
            owner.snapshot().runs[0].state,
            WorkflowState::Settled {
                outcome: WorkflowExecutionOutcome::Cancelled
            }
        ));
    }

    #[test]
    fn committed_publication_delivers_the_native_revision_chain_without_a_false_gap() {
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let sink = delivered.clone();
        owner.install_publication_observer(Arc::new(move |cuts, receipt| {
            sink.lock().unwrap().push((cuts, receipt));
        }));
        owner.register(run(1));
        owner.update(&run(1).id, |view| view.steps_consumed = 1);
        owner.update(&run(1).id, |view| view.steps_consumed = 2);
        owner.publish_committed(10);
        owner.update(&run(1).id, |view| view.steps_consumed = 3);
        owner.publish_committed(20);
        let batches = delivered.lock().unwrap();
        assert_eq!(batches[0].1, 10);
        assert_eq!(
            batches[0]
                .0
                .iter()
                .map(|cut| cut.revision.0)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(batches[1].1, 20);
        assert_eq!(
            batches[1]
                .0
                .iter()
                .map(|cut| cut.revision.0)
                .collect::<Vec<_>>(),
            [4]
        );
        assert_eq!(
            batches[1].0.last().map(Arc::as_ref),
            Some(&owner.snapshot())
        );
    }

    #[test]
    fn observation_window_loss_preserves_authoritative_current_cut() {
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        owner.register(run(1));
        let before = owner.snapshot();
        for steps in 1..=512 {
            owner.update(&run(1).id, |view| view.steps_consumed = steps);
        }
        let current = owner.snapshot();
        let cuts = owner.cuts_after(before.revision);
        assert!(
            cuts[0].revision.0 > before.revision.0 + 1,
            "the consumer must detect expired revisions"
        );
        assert_eq!(cuts.last(), Some(&current));
        assert_eq!(current.runs[0].steps_consumed, 512);
        assert!(cuts.len() <= MAX_WORKFLOW_CUTS);
        assert!(owner.state.lock().unwrap().bytes <= MAX_WORKFLOW_CUT_BYTES);
        assert_eq!(owner.snapshot(), current, "resync never executes work");
    }

    #[tokio::test]
    async fn node_completion_between_native_read_and_client_cursor_has_no_gap() {
        use crate::session_view::projection::{LiveProjection, SubscriberPoll};
        let owner = WorkflowReadModel::new(run(1).id.conversation_id);
        let node = rustx_transcript::runtime::workflow::test_instance("projection", "node");
        let mut view = run(1);
        view.id = node.block.run.clone();
        let mut row = WorkflowInstanceView::new(
            node.block.clone(),
            Some(node.node.clone()),
            rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Tool,
        );
        row.state = WorkflowState::Running;
        view.instances.push(row);
        owner.register(view);
        let prepared = owner.snapshot();
        let (committed, commit) = tokio::sync::oneshot::channel();
        let native = owner.clone();
        tokio::spawn(async move {
            native.node(&node, |row| {
                row.state = WorkflowState::Settled {
                    outcome: WorkflowExecutionOutcome::Completed,
                }
            });
            committed.send(()).unwrap();
        });
        commit.await.unwrap();
        let model = crate::scripted_suites::support::model::scripted_session_model(Arc::new(
            crate::scripted_suites::support::model::NullAdapter,
        ))
        .view();
        let mut client = LiveProjection::new(
            prepared.runs[0].id.conversation_id.clone(),
            vec![],
            crate::observation::capability_source::CapabilityView {
                revision: crate::runtime::identity::CapabilityRevision::new(1),
                tools: vec![],
                available_tools: vec![],
                skills: vec![],
                sources: vec![],
            },
            Some(model),
        );
        client.fold_workflows(prepared.clone());
        let (snapshot, cursor) = client.snapshot().unwrap();
        assert_eq!(snapshot.workflows, prepared);
        let (subscriber, _) = client.subscribe(cursor).unwrap();
        for cut in owner.cuts_after(prepared.revision) {
            client.fold_workflows(cut);
        }
        assert!(matches!(
            client.poll_subscriber(subscriber),
            SubscriberPoll::Deliver { .. }
        ));
        assert!(matches!(
            client.snapshot().unwrap().0.workflows.runs[0].instances[0].state,
            WorkflowState::Settled {
                outcome: WorkflowExecutionOutcome::Completed
            }
        ));
        assert_eq!(
            client.snapshot().unwrap().0.messages,
            [] as [rustx_transcript::message::types::MessageBlock; 0]
        );
    }
}
