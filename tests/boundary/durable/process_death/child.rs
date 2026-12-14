//! The child side of the FND-06 conformance harness.
//!
//! A child is a real runtime process: it composes the same
//! [`LocalConversationCore`] the `rustx` binary composes — the real
//! `ConversationRuntime`, the real durable `SQLite` authority, the real Tool
//! Plane, the real capability/resource loader over the parent's on-disk lab —
//! and drives it with a scripted provider adapter so every model turn is a
//! fixed sequence of canonical events.
//!
//! A child never exits on its own. Each scenario ends by announcing a note and
//! blocking in a control rendezvous, so the parent always owns the moment of
//! death. Between rendezvous the child can be frozen at any instrumented
//! durable boundary through the [`process_death`] gate the parent armed.
//!
//! [`process_death`]: crate::runtime::process_death

mod event_recorder;

use crate::launch_fixture::LaunchFixture;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::super::super::support::fake::{
    FakeModel, FakeStep, ScriptedCall, model_release, tool_call_events,
};
use super::super::super::support::model::{FixtureModel, ScriptedAdapterFactory, fixture_registry};
use crate::conversation::SurfaceRevision;
use crate::events::types::RuntimeEvent;
use crate::local_runtime::session_display_projection::publication_test_support;
use crate::message::content::TextBlock;
use crate::message::types::{ContentBlockIndex, UserContentBlock};
use crate::model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use crate::model::event::ModelEvent;
use crate::model::finish::ModelFinishReason;
use crate::model::types::ModelProtocol;
use crate::runtime::ApprovalDecision;
use crate::runtime::conversation_runtime::ConversationRuntime;
use crate::runtime::identity::{
    AgentId, ConversationId, MessageId, SessionId, SubagentId, ToolCallId, ToolId,
};
use crate::runtime::interaction::InteractionResponse;
use crate::runtime::observation::PendingObservations;
use crate::runtime::process_death;
use crate::session_execution_support::ExecutionFixture;
use crate::tools::types::ToolCallStart;
use rustx::local_runtime::composition::{
    HeadlessConversationRuntime, LocalConversationCore, LocalRuntimeDependencies,
};
use rustx::local_runtime::config::CurrentRuntimeConfig;
use rustx::local_runtime::session::{SessionCatalog, SessionPersistentState};
use rustx::local_runtime::session_controller::SessionController;

use super::ROOT_ENV;
use super::harness::{CONVERSATION, MODEL};

// ---------------------------------------------------------------------------
// Scenario names, shared with the parent
// ---------------------------------------------------------------------------

/// One inbound message answered by one plain streaming text turn.
pub(crate) const TEXT_TURN: &str = "text_turn";
pub(crate) const HELD_TEXT: &str = "held_text";
/// Structurally complete provider output rejected by native tool preflight:
/// the call's tool id and name disagree, which is a contract violation that
/// fails the attempt before the Assistant commit. Its provider/publication
/// facts never authorize canonical tool execution.
pub(crate) const REJECTED_TOOL_TURN: &str = "rejected_tool_turn";
pub(crate) const GOAL_ROUND: &str = "goal_round";
pub(crate) const GOAL_REOPEN_PAUSED: &str = "goal_reopen_paused";
pub(crate) const GOAL_RECOVER_INTERRUPT: &str = "goal_recover_interrupt";
pub(crate) const GOAL_RECOVER_STALE_INTERRUPT: &str = "goal_recover_stale_interrupt";
pub(crate) const HUMAN_RECOVER_INTERRUPT: &str = "human_recover_interrupt";
/// [`TEXT_TURN`] composed with **no** observation bridge installed, so no
/// client-facing consumer exists at the moment of death.
pub(crate) const TEXT_TURN_NO_CLIENT: &str = "text_turn_no_client";
/// One turn whose whole payload fits under the coalescer's byte threshold, so
/// the publication terminal transaction carries the only frame.
pub(crate) const TERMINAL_ONLY_TURN: &str = "terminal_only_turn";
/// One streaming text turn whose terminal event leaves a tool-call proposal
/// structurally incomplete, so `assembler.finish()` rejects the turn after
/// frames were already released.
pub(crate) const STRUCTURAL_FAILURE: &str = "structural_failure";
/// One inbound message answered by a tool-calling turn, its real native Read
/// execution, and a continuation turn.
pub(crate) const TOOL_TURN: &str = "tool_turn";
pub(crate) const HOOK_MIXED_BATCH: &str = "hook_mixed_batch";
/// [`TOOL_TURN`] with native Read requiring approval and a child that approves.
pub(crate) const TOOL_APPROVAL: &str = "tool_approval";
/// [`TOOL_TURN`] with native Read requiring approval and a child that never
/// answers, so the waiter is still pending at process death.
pub(crate) const TOOL_APPROVAL_PENDING: &str = "tool_approval_pending";
/// A settled tool execution, a continuation request in flight, and a second
/// inbound accepted during it.
pub(crate) const TOOL_CONTINUATION_INBOUND: &str = "tool_continuation_inbound";
/// One turn that starts a real detached background Bash execution.
pub(crate) const BACKGROUND_TOOL: &str = "background_tool";
/// One turn that durably owns a real subagent child process (Issue #60).
pub(crate) const SUBAGENT_TOOL: &str = "subagent_tool";
/// [`SUBAGENT_TOOL`] whose owned child answers with its terminal result, so
/// the terminal candidate is known and the publication transaction runs.
pub(crate) const SUBAGENT_SETTLED: &str = "subagent_settled";
/// A native rustx child produces its own physical receipt before the parent dies.
pub(crate) const REAL_SUBAGENT_SETTLED: &str = "real_subagent_settled";
/// A real child settles, but `SQLite` rejects all terminal publication attempts.
pub(crate) const REAL_SUBAGENT_PUBLICATION_FAILURE: &str = "real_subagent_publication_failure";
/// The same real durable Agent settles once, then admits a second activation.
pub(crate) const REAL_SUBAGENT_RESUME: &str = "real_subagent_resume";
/// Recompose the exact durable store and report recovered owner settlement.
pub(crate) const REOPEN_SUBAGENT_SETTLEMENT: &str = "reopen_subagent_settlement";
/// Recompose, then resume to prove consumed physical activation IDs are not reused.
pub(crate) const REOPEN_SUBAGENT_RESUME: &str = "reopen_subagent_resume";

/// One settled turn, an explicit manual compaction with a parked summary
/// request, and one more settled turn afterwards.
pub(crate) const COMPACTION: &str = "compaction";
/// Reopen an incomplete auxiliary Call without admitting any new work.
pub(crate) const AUXILIARY_REOPEN: &str = "auxiliary_reopen";
/// A root-local Title owner with one committed native Human boundary.
pub(crate) const SESSION_TITLE: &str = "session_title";
/// First timestamp-less Human follows a previously settled Runtime preview.
pub(crate) const SESSION_TITLE_AFTER_RUNTIME: &str = "session_title_after_runtime";
/// Native Title startup recovery, held inert before any new admission.
pub(crate) const SESSION_TITLE_RECOVER_INERT: &str = "session_title_recover_inert";
/// Activate the native Title owner on a consumed source, with no provider script.
pub(crate) const SESSION_TITLE_REOPEN: &str = "session_title_reopen";
/// One settled attempt, a rendezvous the parent edits resources in, and a
/// second attempt whose continuation issues a native Read of the edited Skill.
pub(crate) const LIVE_RESOURCE_EDIT: &str = "live_resource_edit";
/// One settled attempt, an explicit runtime reload at a quiescent boundary,
/// and one more attempt afterwards.
/// A reload attempted while an attempt owns the session.
/// A reload attempted while a **compaction** owns the session.
/// A reload attempted while a pending **interaction** owns the session.
pub(crate) const SCRIPT_REOPEN: &str = "script_reopen";
pub(crate) const SCRIPT_START: &str = "script_start";
pub(crate) const SCRIPT_RESUME: &str = "script_resume";
pub(crate) const WORKFLOW_RUN_START: &str = "workflow_run_start";
/// Recompose after a workflow crash without admitting any new work or model calls.
pub(crate) const WORKFLOW_RUN_REOPEN: &str = "workflow_run_reopen";
/// A reopened conversation that admits one new request.
pub(crate) const COLD_RESUME: &str = "cold_resume";
/// One unresolved publication whose terminal attempt transition can be
/// killed and retried through startup recovery.
pub(crate) const UNRESOLVED_CARRYOVER: &str = "unresolved_carryover";
/// Two partial transient retries followed by a canonical success, killed at
/// the final attempt-terminal boundary so recovery must not select either
/// older retry audit as carryover.
pub(crate) const INTERNAL_RETRY_SUCCESS: &str = "internal_retry_success";
/// A reopened conversation whose new attempt reads the Skill file again.
pub(crate) const COLD_RESUME_READ: &str = "cold_resume_read";
/// Composition only: the child reports whether the current resources produced
/// a runtime at all.
pub(crate) const COMPOSE_ONLY: &str = "compose_only";
/// Inbound accepted durably with no adoption.
pub(crate) const INBOUND_ONLY: &str = "inbound_only";
/// One settled attempt, then a **second** ordinary inbound message, so a kill
/// can land inside the adoption/attempt-start window of a later turn of an
/// ordinary multi-turn conversation.
pub(crate) const SECOND_TURN: &str = "second_turn";
/// A streaming turn that is still open while a second inbound is accepted.
pub(crate) const STREAMING_INBOUND: &str = "streaming_inbound";
/// A reload attempted while a **foreground Tool execution** is running.
/// A catalog-owning child that answers two turns, durably owns a background
/// execution and a subagent child, and then cuts a new lineage at the second
/// user message with `/fork`.
pub(crate) const SESSION_FORK: &str = "session_fork";
/// [`SESSION_FORK`] cut with `/branch` — a new node inside the same Session
/// rather than a new Session — so the cut rule is proven for both operations.
pub(crate) const SESSION_BRANCH: &str = "session_branch";
/// A catalog-owning child that reopens whatever lineage the catalog says is
/// active and answers one turn on it.
pub(crate) const SESSION_RESUME: &str = "session_resume";
/// A catalog-owning child with the one-shot display-projection publisher
/// (Issue #386) armed exactly the way production composition arms it, killed
/// around the publisher's own catalog commit with its first boundary
/// committed but its model turn parked forever.
pub(crate) const SESSION_PROJECTION: &str = "session_projection";
/// One turn that starts a detached background execution, then a **second**
/// inbound turn whose Agent Status is composed while that execution is live.
pub(crate) const BACKGROUND_STATUS: &str = "background_status";
/// A native Todo mutation followed by a continuation, used to kill the
/// process around the Issue #130 opportunity and start boundaries.
pub(crate) const TODO_STATUS_TURN: &str = "todo_status_turn";
/// A reopened conversation that submits **nothing**, so recovery behavior can
/// be observed without a new inbound request creating work.
pub(crate) const RESUME_IDLE: &str = "resume_idle";
pub(crate) const RESUME_STOP_SETTLED: &str = "resume_stop_settled";
pub(crate) const HOOK_PROMPT: &str = "hook_prompt";
pub(crate) const RESUME_HOOK_PROMPT: &str = "resume_hook_prompt";
pub(crate) const PROMPT_ID: &str = "0199c989-03a0-7000-8000-000000000632";
pub(crate) const RESUME_STOP_CANCEL: &str = "resume_stop_cancel";
pub(crate) const RESUME_STOP_STEER: &str = "resume_stop_steer";

/// A text payload larger than the coalescer's default byte threshold, so the
/// publication plane provably stages and releases frames *before* the stream
/// terminal — the "staged/released frames" precondition of the P/U/C cases.
const WIDE_TEXT: &str = "FND-06 streamed publication payload. ..........................................................................................................................................................................................................................................";

/// The already-discovered Skill file every resource scenario reads.
pub(crate) const SKILL_FILE: &str = ".agents/skills/alpha/SKILL.md";

// ---------------------------------------------------------------------------
// Control channel
// ---------------------------------------------------------------------------

/// Announces one fact to the owning parent without blocking.
fn note(text: &str) {
    process_death::send_line(&serde_json::json!({"kind": "note", "text": text}).to_string());
}

/// Announces one fact and blocks until the parent releases this child.
///
/// This is a control rendezvous: while it blocks, the child executes nothing,
/// so the parent's `SIGKILL` lands on a provably idle process.
fn rendezvous(text: &str) {
    note(text);
    let line = process_death::recv_line().expect("the parent released this child");
    assert!(
        line.contains("\"go\""),
        "unexpected FND-06 parent command {line}"
    );
}

/// Announces that the scenario finished and never returns.
///
/// The parent owns the exit: this child waits for its `SIGKILL`. If the parent
/// itself disappears the control socket reports end of file, and the child
/// ends rather than becoming an orphan.
fn idle() -> ! {
    note("idle");
    process_death::orphan_watchdog()
}

/// Blocks forever while still **owning** everything the scenario composed.
///
/// Taking the owner by value is the whole point. A scenario that ends without
/// waiting on runtime work — the no-client child, the composed-but-never-
/// activated child — would otherwise release the last semantic owner of its
/// `ConversationRuntime` on the way out. That closes the admission wake gate,
/// the admission worker reaches its terminal condition and exits, and the
/// armed durable boundary is never reached: the parent would then fail on its
/// outer liveness bound rather than on a conformance verdict, and whether it
/// failed at all would depend on which of the two won the race. Owning the
/// runtime here makes "the child is alive and idle at the moment of death" a
/// property of the type system instead of the scheduler.
///
/// Parking asynchronously (rather than blocking this thread) keeps every
/// runtime worker thread free, so the admission worker still reaches its
/// boundary on a single-core machine.
async fn park_owning<T>(_owner: T) -> ! {
    note("idle");
    std::thread::spawn(process_death::orphan_watchdog);
    loop {
        std::future::pending::<()>().await;
    }
}

// ---------------------------------------------------------------------------
// Observation log
// ---------------------------------------------------------------------------

/// One recorded runtime fact of this child.
///
/// Deliberately narrow: a scenario waits only on an attempt terminal or on a
/// published interaction, and every other conformance fact is read from the
/// durable authority by the parent after the kill.
#[derive(Debug, Clone)]
enum Seen {
    Event(Box<RuntimeEvent>),
    InteractionPending,
}

/// The child's deterministic view of what the runtime has already done.
///
/// Waiting on this log is never polling: [`Log::wait_for`] parks on the
/// observation notification and re-reads the recorded prefix, so it advances
/// only when the runtime actually published a new fact.
struct Log {
    seen: Mutex<Vec<Seen>>,
    notify: tokio::sync::Notify,
    runtime: Mutex<Option<ConversationRuntime>>,
}

impl Log {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            notify: tokio::sync::Notify::new(),
            runtime: Mutex::new(None),
        })
    }

    fn push(&self, seen: Seen) {
        self.seen.lock().expect("log lock").push(seen);
        self.notify.notify_waiters();
    }

    fn snapshot(&self) -> Vec<Seen> {
        self.seen.lock().expect("log lock").clone()
    }

    /// Blocks until `predicate` holds over the recorded facts.
    async fn wait_for(&self, predicate: impl Fn(&[Seen]) -> bool) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if predicate(&self.snapshot()) {
                return;
            }
            notified.await;
        }
    }

    /// Blocks until `count` attempt terminal facts are recorded.
    async fn wait_settled(&self, count: usize) {
        self.wait_for(|seen| terminal_count(seen) >= count).await;
        let runtime = self
            .runtime
            .lock()
            .expect("fixture runtime")
            .clone()
            .expect("bound fixture runtime");
        runtime
            .attempt_settlement(u64::try_from(count).unwrap().saturating_sub(1))
            .await;
    }
}

fn terminal_count(seen: &[Seen]) -> usize {
    seen.iter()
        .filter(|entry| {
            matches!(entry, Seen::Event(event) if matches!(
                **event,
                RuntimeEvent::AttemptCompleted { .. }
                    | RuntimeEvent::AttemptCancelled { .. }
                    | RuntimeEvent::AttemptFailed { .. }
                    | RuntimeEvent::AttemptTimedOut { .. }
                    | RuntimeEvent::AttemptLimitExceeded { .. }
            ))
        })
        .count()
}

/// Waits for the exact outcome of one `subagent` creation call and returns
/// the Agent and first-activation identity it accepted.
///
/// An attempt terminal is no evidence of creation: a rejected call is a
/// failed Tool result that the scripted parent answers with its final turn,
/// so the attempt still completes. This waits for the first decisive fact —
/// the call's own terminal Tool fact, or an attempt terminal proving the call
/// never finished — so a rejected creation fails here with its real outcome
/// instead of hanging or surfacing later as an empty registry. Acceptance
/// counts only when the durable ownership fact of this same call names the
/// same identities the Tool result returned; that fact commits before the
/// Tool result exists, so it is already journaled here.
async fn accepted_creation(
    log: &Log,
    runtime: &ConversationRuntime,
    call: &ToolCallId,
) -> (AgentId, SubagentId) {
    let finished = |seen: &[Seen]| {
        seen.iter().any(|entry| {
            matches!(entry, Seen::Event(event) if matches!(
                &**event,
                RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                    | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. }
                    if tool_call_id == call
            ))
        })
    };
    log.wait_for(|seen| finished(seen) || terminal_count(seen) >= 1)
        .await;
    let seen = log.snapshot();
    let events: Vec<&RuntimeEvent> = seen
        .iter()
        .filter_map(|entry| match entry {
            Seen::Event(event) => Some(&**event),
            Seen::InteractionPending => None,
        })
        .collect();
    let facts = || {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    RuntimeEvent::ToolExecutionStarted { .. }
                        | RuntimeEvent::ToolExecutionDeadlineFired { .. }
                        | RuntimeEvent::ToolExecutionCancellationRequested { .. }
                        | RuntimeEvent::ToolExecutionSettlementObserved { .. }
                        | RuntimeEvent::ToolExecutionCompleted { .. }
                        | RuntimeEvent::ToolExecutionFailed { .. }
                        | RuntimeEvent::AttemptCompleted { .. }
                        | RuntimeEvent::AttemptCancelled { .. }
                        | RuntimeEvent::AttemptFailed { .. }
                        | RuntimeEvent::AttemptTimedOut { .. }
                        | RuntimeEvent::AttemptLimitExceeded { .. }
                )
            })
            .collect::<Vec<_>>()
    };
    let Some(result) = events.iter().find_map(|event| match event {
        RuntimeEvent::ToolExecutionCompleted {
            tool_call_id,
            result,
            ..
        } if tool_call_id == call => Some(result),
        _ => None,
    }) else {
        panic!(
            "creation call {} produced no Tool result; facts: {:#?}",
            call.as_str(),
            facts()
        );
    };
    assert!(
        result.status == crate::tools::types::ToolExecutionStatus::Success,
        "creation call {} was not accepted: {:?} {:?}; facts: {:#?}",
        call.as_str(),
        result.status,
        result.content,
        facts()
    );
    let accepted = result
        .content
        .iter()
        .find_map(|content| match content {
            crate::tools::types::ToolResultContent::Json { value } => Some(value),
            _ => None,
        })
        .expect("an accepted creation result is structured");
    let agent_id = AgentId::new(accepted["agent_id"].as_str().expect("accepted agent_id"));
    let activation_id = SubagentId::new(
        accepted["activation_id"]
            .as_str()
            .expect("accepted activation_id"),
    );
    let store = runtime.tool_runtime().durable_store();
    let mut cursor = None;
    let mut owned = Vec::new();
    loop {
        let page = store.read_events(cursor, 64).expect("Event Journal page");
        if page.events.is_empty() {
            break;
        }
        owned.extend(
            page.events
                .into_iter()
                .map(|envelope| envelope.event)
                .filter(|event| {
                    matches!(
                        event,
                        RuntimeEvent::SubagentOwnershipCommitted { origin, .. }
                            if origin.tool_call_id() == Some(call)
                    )
                }),
        );
        cursor = page.next_sequence;
    }
    assert!(
        matches!(
            owned.as_slice(),
            [RuntimeEvent::SubagentOwnershipCommitted {
                child_agent_id,
                subagent_id,
                admitted_authority: Some(authority),
                ..
            }] if *child_agent_id == agent_id
                && *subagent_id == activation_id
                && *authority == agent_id
        ),
        "the accepted creation has exactly one matching ownership fact: {owned:#?}"
    );
    (agent_id, activation_id)
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

/// The explicit startup paths of one child, derived from the parent's lab.
fn lab_paths(root: &Path) -> LaunchFixture {
    LaunchFixture {
        config: root.join("rustx.toml"),
        startup_session: rustx::local_runtime::StartupSession::Empty,
        workspace: root.join("workspace"),
        runtime_root: root.join("private"),
    }
}

/// One still-inert composed runtime hook — the seam the catalog-owning
/// scenarios use to arm the display-projection publisher (Issue #386)
/// exactly where production composition arms it.
type BeforeActivation = Box<dyn FnOnce(&ConversationRuntime) + Send>;

/// One composed child runtime.
struct Child {
    _observer: Option<event_recorder::ObserverTask>,
    headless: HeadlessConversationRuntime,
    model: Arc<FakeModel>,
    log: Arc<Log>,
    _execution: ExecutionFixture,
}

struct RuntimeLineage {
    conversation: ConversationId,
    artifacts_root: PathBuf,
    database_path: PathBuf,
    access: Arc<crate::runtime::local_storage::ConversationAccess>,
    controller: SessionController,
    session: SessionId,
}

impl Child {
    fn runtime(&self) -> &ConversationRuntime {
        self.headless.runtime()
    }

    /// Composes the real local runtime over the parent's lab and activates it.
    ///
    /// `approve` decides what this child does with a native interaction: an
    /// approving child answers the request it observes, a non-approving child
    /// leaves the waiter pending forever. `client` decides whether an
    /// observation bridge — the seam a Runtime Client attaches through — exists
    /// at all, which is how the "no client present at crash time" case is
    /// built.
    async fn compose(
        root: &Path,
        scripts: Vec<Vec<FakeStep>>,
        approve: bool,
        client: bool,
    ) -> Result<Self, String> {
        Self::compose_lineage(root, scripts, approve, client, None, None).await
    }

    /// Composes over an explicit lineage instead of this lab's fixed one.
    ///
    /// `lineage` is `Some((conversation, artifacts_root))` for the
    /// catalog-owning scenarios, whose active conversation identity and
    /// private database directory are allocated by the Session catalog rather
    /// than fixed by the harness. `before_activation` runs on the composed,
    /// still-inert runtime — the one moment production arms the display
    /// projection publisher (Issue #386).
    async fn compose_lineage(
        root: &Path,
        scripts: Vec<Vec<FakeStep>>,
        approve: bool,
        client: bool,
        lineage: Option<RuntimeLineage>,
        before_activation: Option<BeforeActivation>,
    ) -> Result<Self, String> {
        let paths = lab_paths(root);
        let launch = paths.try_resolve()?;
        let runtime_config = launch.config().clone();
        let model = Arc::new(FakeModel::new(scripts));
        let adapter: Arc<dyn crate::model::ModelAdapter> = model.clone();
        let scenario = std::env::var(super::SCENARIO_ENV).unwrap_or_default();
        let real_child = matches!(
            scenario.as_str(),
            REAL_SUBAGENT_SETTLED
                | REAL_SUBAGENT_PUBLICATION_FAILURE
                | REAL_SUBAGENT_RESUME
                | REOPEN_SUBAGENT_SETTLEMENT
                | REOPEN_SUBAGENT_RESUME
        );
        let dependencies = LocalRuntimeDependencies {
            child_program: real_child
                .then(|| rustx_process_supervisor::invocation::companion_binary("rustx")),
            ..LocalRuntimeDependencies::default()
        };
        let registry = if matches!(
            scenario.as_str(),
            SCRIPT_START | SCRIPT_RESUME | SCRIPT_REOPEN
        ) {
            crate::model::invocation::ModelBindingRegistry::new(
                launch
                    .models
                    .resolve(&launch.credentials)
                    .expect("resolve emulator catalog"),
            )
            .expect("bind script provider emulator")
        } else if real_child {
            // The parent remains deterministically scripted. Its frozen provider
            // configuration is real, so the spawned rustx child uses the local
            // HTTP fixture through the ordinary supported provider adapter.
            crate::model::invocation::ModelBindingRegistry::new_with_scripted_adapters(
                launch
                    .models
                    .resolve(&launch.credentials)
                    .expect("local fixture model"),
                &ScriptedAdapterFactory::new(adapter),
            )
            .expect("parent bindings")
        } else {
            fixture_registry(
                &[
                    FixtureModel::text(MODEL, ModelProtocol::OpenAiChatCompletions)
                        .with_context_window(1_000_000)
                        .with_max_output_tokens(4096),
                ],
                &ScriptedAdapterFactory::new(adapter),
            )
        };
        let state = SessionPersistentState {
            session_config: None,
            session_resources: None,
            model: Some(runtime_config.initial_model().clone().clone()),
            ..SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
                std::path::PathBuf::from("/"),
            ))
        };
        let (conversation_id, artifacts_root, database_path, access, execution) = if let Some(
            lineage,
        ) = lineage
        {
            let execution = ExecutionFixture::for_session(
                &paths.workspace,
                lineage.controller,
                lineage.session,
            );
            (
                lineage.conversation,
                lineage.artifacts_root,
                lineage.database_path,
                lineage.access,
                execution,
            )
        } else {
            let controller = Arc::new(
                crate::runtime::local_storage::ProductController::acquire(&launch.runtime_root)
                    .map_err(|error| error.to_string())?,
            );
            let artifacts_root = controller.root().join("sessions/ses_0199c989-03a0-7000-8000-000000000001/conversations/conv_0199c989-03a0-7000-8000-000000000001");
            let access = crate::runtime::local_storage::ConversationAccess::start(
                controller,
                &artifacts_root,
            )
            .map_err(|error| error.to_string())?;
            let database_path = super::harness::lab_database(access.root());
            (
                ConversationId::new(CONVERSATION),
                artifacts_root,
                database_path,
                Arc::new(access),
                ExecutionFixture::new(&paths.workspace),
            )
        };
        let core = LocalConversationCore::compose_with_access(
            &launch,
            &dependencies,
            Arc::new(crate::runtime::types::SystemClock),
            registry,
            runtime_config,
            state,
            conversation_id,
            artifacts_root,
            &database_path,
            access,
            crate::local_runtime::composition::McpInitialSubmission::default(),
            &crate::runtime::cancellation::CancellationSignal::new(),
            &[],
            Some(execution.scope.clone()),
            None,
        )
        .await
        .map_err(|error| format!("{error:?}"))?;

        let log = Log::new();
        *log.runtime.lock().expect("fixture runtime") = Some(core.runtime().clone());
        let observer = client
            .then(|| event_recorder::bind(&core, Arc::clone(&log), approve))
            .transpose()?;
        if let Some(before_activation) = before_activation {
            before_activation(core.runtime());
        }
        let headless = core.into_headless();
        Ok(Self {
            _observer: observer,
            headless,
            model,
            log,
            _execution: execution,
        })
    }

    /// Composes and panics on failure: every scenario except [`COMPOSE_ONLY`]
    /// requires a runtime.
    async fn require(
        root: &Path,
        scripts: Vec<Vec<FakeStep>>,
        approve: bool,
        client: bool,
    ) -> Self {
        match Self::compose(root, scripts, approve, client).await {
            Ok(child) => child,
            Err(error) => panic!("the FND-06 child could not compose its runtime: {error}"),
        }
    }

    fn submit(&self, body: &str) {
        futures_util::FutureExt::now_or_never(self.runtime().submit_inbound(user_text(body)))
            .expect("fixture has no input hook")
            .expect("accept the inbound message");
    }

    /// Stages one **real** OS process as this conversation's next subagent
    /// child and returns the control peer the registry's driver talks to.
    ///
    /// The process runs `command` in *this* child's process group, exactly
    /// like the background row's real `sleep 300`: the parent's `killpg`
    /// reaps it with everything else, and until then a long-running one is a
    /// genuine orphan candidate. A child whose peer is never answered stays
    /// durably owned and unsettled at the moment of death; one that answers
    /// (and whose process exits, so the driver can observe a physical
    /// terminal) drives the publication transaction instead.
    fn stage_live_subagent_child(&self, root: &Path, command: &str) -> tokio::net::UnixStream {
        let (driver_end, peer) = tokio::net::UnixStream::pair().expect("subagent control pair");
        let (observation_end, _observation_peer) =
            tokio::net::UnixStream::pair().expect("subagent observation pair");
        let process = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the staged subagent child process");
        let runtime_root = root.join("private/sessions/ses_0199c989-03a0-7000-8000-000000000001/conversations/conv_0199c989-03a0-7000-8000-000000000001/incarnations/staged");
        std::fs::create_dir_all(&runtime_root).expect("staged child runtime root");
        self.runtime()
            .subagent_registry()
            .expect("the composed runtime owns a subagent registry")
            .push_staged_override(crate::runtime::subagent::process::StagedChild::for_test(
                process,
                driver_end,
                observation_end,
                runtime_root,
            ));
        peer
    }

    /// Blocks until the scripted model parked mid-stream.
    async fn wait_model_parked(&self) {
        let mut parked = self.model.parked();
        parked
            .wait_for(|parked| *parked)
            .await
            .expect("the scripted model park watch stays open");
    }
}

/// Composes one **catalog-owning** child.
///
/// This is the same composition the `rustx` binary performs for a native
/// Session, minus the model registry (a conformance child scripts its
/// provider) and the Runtime Client host (this child answers no protocol
/// input): the real `SessionCatalog` on the lab's runtime-private root, the
/// real conversation runtime of whatever node the catalog says is active, and
/// the real `SessionController` over that catalog. Fork and branch are then
/// the production App Server `session/fork` / `session/branch` owner
/// operations, not a harness re-implementation of them.
async fn compose_session_child(
    root: &Path,
    session_ordinal: usize,
    scripts: Vec<Vec<FakeStep>>,
    arm_projection: bool,
) -> (Child, SessionLineage) {
    let paths = lab_paths(root);
    let config_bytes = std::fs::read(&paths.config).expect("read the lab runtime config");
    let runtime_config =
        CurrentRuntimeConfig::from_toml_slice(&config_bytes).expect("valid runtime config");
    let template = SessionPersistentState {
        session_config: None,
        session_resources: None,
        model: Some(runtime_config.initial_model().clone().clone()),
        ..SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
            paths.workspace.clone(),
        ))
    };
    // The lab's first Session is pre-existing product state, published
    // before (and outside) any instrumented publication boundary.
    if SessionCatalog::open_existing(&paths.runtime_root)
        .expect("read the native Session catalog")
        .is_none()
    {
        SessionCatalog::create(&paths.runtime_root, &template)
            .expect("publish the first native Session");
    }
    let session_id = SessionCatalog::open_existing(&paths.runtime_root)
        .expect("read the native Session catalog")
        .expect("a native Session catalog")
        .persisted_session_ids()[session_ordinal]
        .clone();
    // The one native product owner, exactly as the App Server composes it:
    // it owns the product root and grants the allocation authority this
    // child's runtime composes over.
    let controller =
        SessionController::open(&paths.runtime_root).expect("open the native Session owner");
    let access = controller
        .acquire_session(&session_id, None)
        .await
        .expect("an active Session lineage");
    let node = access.node.clone();
    let artifacts_root = access.allocation_path.clone();
    let projection_session = arm_projection.then(|| session_id.clone());
    // Arm exactly the way production composition does (Issue #386): the
    // catalog held weakly through the controller, the subscription taken
    // while the runtime is still inert.
    let scenario = std::env::var(super::SCENARIO_ENV).unwrap_or_default();
    let title_scenario = matches!(
        scenario.as_str(),
        SESSION_TITLE
            | SESSION_TITLE_AFTER_RUNTIME
            | SESSION_TITLE_RECOVER_INERT
            | SESSION_TITLE_REOPEN
    );
    let before_activation = if title_scenario {
        let catalog = controller.downgrade_catalog();
        let title_session = session_id.clone();
        Some(Box::new(move |runtime: &ConversationRuntime| {
            if matches!(
                scenario.as_str(),
                SESSION_TITLE | SESSION_TITLE_AFTER_RUNTIME
            ) {
                // A canonical boundary alone carries no primary-answer obligation.
                // This isolates the real Title owner and its own durable starts.
                let source = if scenario == SESSION_TITLE_AFTER_RUNTIME {
                    crate::message::types::UserSource::Runtime
                } else {
                    crate::message::types::UserSource::Human
                };
                runtime.append_title_source_for_test(&title_source_message(
                    "msg_0199c989-03a0-7000-8000-000000000002",
                    source,
                ));
            }
            crate::local_runtime::session_title::arm(catalog, &title_session, runtime);
            if scenario == SESSION_TITLE_RECOVER_INERT {
                rendezvous("title-reopen:recovered-before-activation");
            }
        }) as BeforeActivation)
    } else {
        projection_session.map(|session_id| {
            let catalog = controller.downgrade_catalog();
            Box::new(move |runtime: &ConversationRuntime| {
                crate::local_runtime::session_display_projection::arm_display_projection(
                    catalog, session_id, runtime,
                );
            }) as BeforeActivation
        })
    };
    let child = Child::compose_lineage(
        root,
        scripts,
        false,
        true,
        Some(RuntimeLineage {
            conversation: node.conversation_id.clone(),
            artifacts_root,
            database_path: access.database_path.clone(),
            access: access.allocation.clone(),
            controller: controller.clone(),
            session: session_id.clone(),
        }),
        before_activation,
    )
    .await
    .unwrap_or_else(|error| panic!("the FND-06 session child could not compose: {error}"));
    (
        child,
        SessionLineage {
            controller,
            session_id,
            node_id: node.id,
        },
    )
}

fn title_source_message(
    id: &str,
    source: crate::message::types::UserSource,
) -> crate::message::types::MessageBlock {
    crate::message::types::MessageBlock::User(crate::message::types::UserMessageBlock {
        id: MessageId::new(id),
        content: user_text("the title subject"),
        source,
        kind: crate::message::types::InboundKind::Message,
        timestamp: None,
    })
}

/// The durable Session owner and the exact lineage a session child composed.
struct SessionLineage {
    controller: SessionController,
    session_id: rustx::local_runtime::SessionId,
    node_id: rustx::local_runtime::SessionNodeId,
}

/// The `MessageId` of the `nth` (1-based) ordinary human message of the
/// current canonical head, with the head's Surface revision.
///
/// This is exactly the boundary a `/fork` or `/branch` user picks. Runtime
/// messages are skipped explicitly: a detached terminal notice is also an
/// `InboundKind::Message`, so filtering on the kind alone would let a
/// publication the runtime authored become a cut boundary.
fn human_boundary(child: &Child, nth: usize) -> (SurfaceRevision, MessageId) {
    let (revision, messages) = child
        .runtime()
        .historical_head_snapshot()
        .expect("the canonical head snapshot");
    let id = messages
        .iter()
        .filter_map(|message| match message {
            crate::message::types::MessageBlock::User(user)
                if user.kind == crate::message::types::InboundKind::Message
                    && user.source == crate::message::types::UserSource::Human =>
            {
                Some(user.id.clone())
            }
            _ => None,
        })
        .nth(nth - 1)
        .unwrap_or_else(|| panic!("the canonical head holds a {nth}th human message"));
    (revision, id)
}

// ---------------------------------------------------------------------------
// Scripted turns
// ---------------------------------------------------------------------------

fn started() -> FakeStep {
    FakeStep::Emit(ModelEvent::Started)
}

fn text(chunk: &str) -> FakeStep {
    FakeStep::Emit(ModelEvent::TextDelta {
        block_index: ContentBlockIndex::new(0),
        text: chunk.to_owned(),
    })
}

fn done(reason: ModelFinishReason) -> FakeStep {
    FakeStep::Emit(ModelEvent::Completed {
        finish_reason: reason,
        usage: None,
    })
}

fn read_call(id: &'static str, file: &str) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id: "tool-read",
        name: "read",
        arguments: serde_json::json!({"path": file}),
    }
}

fn call_steps(index: u32, call: &ScriptedCall) -> Vec<FakeStep> {
    tool_call_events(index, call)
        .into_iter()
        .map(FakeStep::Emit)
        .collect()
}

/// A fixed pressure-sized payload keeps crash cuts reachable without clocks
/// or sleeps, including with the 64 KiB partial policy.
fn wide_text_chunk() -> FakeStep {
    text(&format!("{WIDE_TEXT}{}", ".".repeat(65_536)))
}

/// One plain streaming text turn whose payload provably crosses the
/// publication byte threshold before the terminal event.
fn wide_text_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        text(" tail"),
        done(ModelFinishReason::Stop),
    ]
}

/// One partial publication whose model request fails before the attempt
/// terminal transaction. The publication audit is durable first; the parent
/// can therefore kill the producer transition and make recovery select the
/// same source from the same keyed audit on its second try.
fn unresolved_output_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::Transport,
                message: "connection interrupted after partial output".to_owned(),
                retry_disposition: ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }),
    ]
}

/// One partial publication that is retryable, so it becomes an internal audit
/// generation rather than an unresolved logical-step outcome.
fn retryable_unresolved_output_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::Transport,
                message: "connection interrupted after partial retry output".to_owned(),
                retry_disposition: ModelRetryDisposition::Transient,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }),
    ]
}

/// The final retry generation is accepted canonically.
fn retry_success_turn() -> Vec<FakeStep> {
    vec![
        started(),
        text("accepted after internal retries"),
        done(ModelFinishReason::Stop),
    ]
}

/// One short turn: nothing crosses the byte threshold, so the terminal
/// transaction carries the only frame.
fn short_text_turn() -> Vec<FakeStep> {
    vec![started(), text("ok"), done(ModelFinishReason::Stop)]
}

/// A turn that releases frames and then leaves a tool-call proposal
/// structurally incomplete at the terminal event.
fn structurally_incomplete_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        FakeStep::Emit(ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(1),
            call: ToolCallStart {
                id: ToolCallId::new("call-partial"),
                tool_id: ToolId::new("tool-read"),
                name: "read".to_owned(),
            },
        }),
        FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(1),
            call_id: ToolCallId::new("call-partial"),
            arguments_delta: "{\"file_p".to_owned(),
        }),
        done(ModelFinishReason::Stop),
    ]
}

/// A turn that proposes one complete tool call after releasing frames.
fn calling_turn(call: &ScriptedCall) -> Vec<FakeStep> {
    let mut steps = vec![started(), wide_text_chunk()];
    steps.extend(call_steps(1, call));
    steps.push(done(ModelFinishReason::ToolCalls));
    steps
}

/// Plays the owned child's side of the delegation exactly once: await the
/// `Delegate` frame, answer with one succeeded terminal result.
///
/// This is the real IPC contract of a v1 child, spoken over the real control
/// channel the registry's driver owns.
async fn answer_subagent_delegation(peer: &mut tokio::net::UnixStream) {
    use crate::runtime::subagent::ipc::{
        ChildFrame, ChildResultStatus, ParentFrame, ResultFrame, read_parent_frame,
        write_child_frame,
    };
    let frame = read_parent_frame(peer).await.expect("a delegation frame");
    assert!(
        matches!(frame, Some(ParentFrame::Delegate(_))),
        "the durably owned child is delegated first"
    );
    write_child_frame(
        peer,
        &ChildFrame::Result(ResultFrame {
            status: ChildResultStatus::Succeeded,
            content: Some("the note says R1".to_owned()),
            report: Some(rustx_types::runtime::subagent::ChildReportSource::new(
                crate::runtime::identity::AttemptId::new("attempt"),
                crate::runtime::identity::MessageId::new("assistant"),
                "the note says R1",
            )),
            diagnostic: None,
        }),
    )
    .await
    .expect("the terminal result frame");
}

fn user_text(body: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: body.to_owned(),
    })]
}

/// Renders one runtime result for the parent's assertions.
fn describe<T: std::fmt::Debug, E: std::fmt::Debug>(result: &Result<T, E>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("{error:?}"),
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Runs one child scenario. Never returns: the parent owns the exit.
pub(crate) fn run(scenario: &str) -> ! {
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("a FND-06 lab root"));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the child tokio runtime");
    // One linear script per scenario makes this future large by construction;
    // boxing it keeps the child's entry frame small.
    runtime.block_on(Box::pin(scenario_body(&root, scenario)));
    idle()
}

#[allow(clippy::too_many_lines)] // one linear script per scenario, by design
async fn scenario_body(root: &Path, scenario: &str) {
    match scenario {
        GOAL_REOPEN_PAUSED => {
            let child = Child::require(root, vec![], false, true).await;
            let runtime = child.runtime();
            assert_eq!(
                runtime.recovery().resume(),
                crate::runtime::recovery::ResumeDisposition::PendingInboundOnly
            );
            let before = runtime.goal_view().unwrap().unwrap().current.unwrap();
            assert_eq!(before.phase, crate::goal::GoalPhase::Paused);
            assert_eq!(before.autonomous_rounds_consumed, 1);
            // Synchronously exercise the actual idle owner after explicit
            // reopen. No duration is used to infer absence of automation.
            for _ in 0..8 {
                runtime.admit_now_for_test();
            }
            assert!(!runtime.has_current_attempt());
            assert_eq!(
                child.model.requests(),
                [] as [crate::model::types::ModelRequest; 0]
            );
            runtime.shutdown().await.unwrap();
            assert_eq!(runtime.goal_view().unwrap().unwrap().current, Some(before));
            assert_eq!(
                child.model.requests(),
                [] as [crate::model::types::ModelRequest; 0]
            );
            note("reenabled-paused-proved");
            park_owning(child).await;
        }
        GOAL_ROUND => {
            let child =
                Child::require(root, vec![vec![FakeStep::ParkUntilCancelled]], false, true).await;
            child
                .runtime()
                .control_goal(crate::goal::GoalControl::Create {
                    objective: "Deliver after the durable round frontier".to_owned(),
                    budget: 2,
                })
                .unwrap();
            park_owning(child).await;
        }
        GOAL_RECOVER_INTERRUPT | GOAL_RECOVER_STALE_INTERRUPT | HUMAN_RECOVER_INTERRUPT => {
            recovered_interrupt(root, scenario).await;
        }
        TEXT_TURN | HELD_TEXT | TEXT_TURN_NO_CLIENT | TERMINAL_ONLY_TURN | STRUCTURAL_FAILURE
        | REJECTED_TOOL_TURN => {
            let script = match scenario {
                HELD_TEXT => vec![started(), wide_text_chunk(), FakeStep::ParkUntilCancelled],
                TERMINAL_ONLY_TURN => short_text_turn(),
                STRUCTURAL_FAILURE => structurally_incomplete_turn(),
                REJECTED_TOOL_TURN => calling_turn(&ScriptedCall {
                    id: "call-mismatched",
                    tool_id: "unknown-tool",
                    name: "read",
                    arguments: serde_json::json!({}),
                }),
                _ => wide_text_turn(),
            };
            let client = scenario != TEXT_TURN_NO_CLIENT;
            let child = Child::require(root, vec![script], false, client).await;
            child.submit("go");
            if client {
                child.log.wait_settled(1).await;
                note("settled");
            } else {
                // With no observation bridge there is no client-facing consumer
                // to wait on: this child is always killed at an armed durable
                // boundary instead. It parks here still owning its runtime, so
                // the admission worker provably survives to reach that
                // boundary.
                note("submitted");
                park_owning(child).await;
            }
        }
        UNRESOLVED_CARRYOVER => {
            let child = Child::require(root, vec![unresolved_output_turn()], false, true).await;
            child.submit("recover unresolved output");
            if std::env::var(process_death::GATE_ENV).is_ok() {
                // The parent chooses a durable terminal boundary. Keeping the
                // runtime alive here makes the process own the exact in-flight
                // transition until SIGKILL.
                park_owning(child).await;
            }
            child.log.wait_settled(1).await;
            note("settled");
        }
        INTERNAL_RETRY_SUCCESS => {
            let child = Child::require(
                root,
                vec![
                    retryable_unresolved_output_turn(),
                    retryable_unresolved_output_turn(),
                    retry_success_turn(),
                ],
                false,
                true,
            )
            .await;
            child.submit("recover internal retry success");
            if std::env::var(process_death::GATE_ENV).is_ok() {
                // The final successful generation has already reached
                // canonical acceptance when this gate is reached. The parent
                // kills the attempt-terminal transaction so recovery must
                // derive that fact from durable request/snapshot evidence.
                park_owning(child).await;
            }
            child.log.wait_settled(1).await;
            note("settled");
        }
        HOOK_MIXED_BATCH => {
            let mut steps = vec![started()];
            steps.extend(call_steps(0, &read_call("gate-A", "note.txt")));
            steps.extend(call_steps(
                1,
                &ScriptedCall {
                    id: "sibling-B",
                    name: "bash",
                    tool_id: "tool-bash",
                    arguments: serde_json::json!({
                        "command": "echo started > hook-sibling-start; while test -f hook-hold; do sleep 0.02; done",
                        "description": "mark sibling dispatch",
                    }),
                },
            ));
            steps.push(done(ModelFinishReason::ToolCalls));
            let child = Child::require(root, vec![steps, short_text_turn()], false, true).await;
            child.submit("run the tool batch");
            child.log.wait_settled(1).await;
            note("settled");
        }
        TOOL_TURN => {
            let call = read_call("call-read-1", "note.txt");
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("continued"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("read the note");
            child.log.wait_settled(1).await;
            note("settled");
        }
        TOOL_APPROVAL | TOOL_APPROVAL_PENDING => {
            // Native Read is always Allow under the built-in matrix; Ask for
            // these approval-interaction proofs comes from Plan + elevation
            // on an elevating tool (Bash other).
            let call = ScriptedCall {
                id: "call-bash-approval-1",
                tool_id: "tool-bash",
                name: "bash",
                arguments: serde_json::json!({
                    // `true` is proven read-only and would Allow under Plan;
                    // a mutating command stays Unproven so elevation Asks.
                    "command": "touch approval-probe.flag",
                    "description": "Process-death approval probe",
                    "elevation_reason": "process-death approval interaction fixture"
                }),
            };
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("continued"), done(ModelFinishReason::Stop)],
                ],
                scenario == TOOL_APPROVAL,
                true,
            )
            .await;
            // Connect control before the Ask wait so a missing InteractionPending
            // surfaces as a note timeout rather than a silent accept hang.
            note("approval-composed");
            child.submit("probe approval");
            if scenario == TOOL_APPROVAL_PENDING {
                // The waiter is process-owned state that never settles here:
                // the parent kills this child while the request is pending.
                child
                    .log
                    .wait_for(|seen| {
                        seen.iter()
                            .any(|entry| matches!(entry, Seen::InteractionPending))
                    })
                    .await;
                note("interaction-pending");
            } else {
                child.log.wait_settled(1).await;
                note("settled");
            }
        }
        TOOL_CONTINUATION_INBOUND => {
            let (release, receiver) = model_release();
            let call = read_call("call-read-continuation", "note.txt");
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![
                        started(),
                        text("continuing"),
                        FakeStep::ParkUntilReleased(receiver),
                        done(ModelFinishReason::Stop),
                    ],
                ],
                false,
                true,
            )
            .await;
            child.submit("read the note");
            // The tool already produced its canonical result and the
            // continuation request is provably in flight.
            child.wait_model_parked().await;
            child.submit("while the continuation runs");
            rendezvous("continuation-in-flight");
            release.send_replace(true);
            child.log.wait_settled(2).await;
            note("settled");
        }
        BACKGROUND_TOOL => {
            let call = ScriptedCall {
                id: "call-bash-1",
                tool_id: "tool-bash",
                name: "bash",
                arguments: serde_json::json!({
                    "command": "sleep 300",
                    "run_in_background": true
                }),
            };
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("started"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("start the background command");
            child.log.wait_settled(1).await;
            note("settled");
        }
        REAL_SUBAGENT_SETTLED
        | REAL_SUBAGENT_PUBLICATION_FAILURE
        | REAL_SUBAGENT_RESUME
        | REOPEN_SUBAGENT_SETTLEMENT
        | REOPEN_SUBAGENT_RESUME => {
            real_subagent_scenario(root, scenario).await;
        }
        SUBAGENT_TOOL | SUBAGENT_SETTLED => {
            let call = ScriptedCall {
                id: "call-subagent-1",
                tool_id: "tool-subagent",
                name: "subagent",
                arguments: serde_json::json!({
                    "agent": "explore",
                    "description": "Inspect workspace note",
                    "prompt": "inspect the workspace note"
                }),
            };
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("delegated"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            // The staged child is a **real** OS process that never answers, so
            // the conversation durably owns a live child at the moment of
            // death. Staging is the registry's own `cfg(test)` seam: the spawn
            // and startup handshake are replaced, and everything the row
            // proves — the ownership commit, the durable lifecycle, recovery
            // reconciliation, and the terminal publication — is the real path.
            // A settling child must also *exit*, because a terminal candidate
            // becomes physical only when the driver reaps the process; an
            // unsettled one must stay alive to be the durably owned child the
            // kill lands on.
            let mut peer = child.stage_live_subagent_child(
                root,
                if scenario == SUBAGENT_SETTLED {
                    "exit 0"
                } else {
                    "exec sleep 300"
                },
            );
            child.submit("delegate the task");
            if scenario == SUBAGENT_SETTLED {
                // Answering the delegation makes the terminal *candidate*
                // durably known while the terminal *publication* is still an
                // uncommitted transaction — the state the publication
                // atomicity row kills in.
                answer_subagent_delegation(&mut peer).await;
            }
            child.log.wait_settled(1).await;
            // Only reached when no boundary was armed. The control peer stays
            // owned so nothing can settle the child from this side.
            note("settled");
            park_owning((child, peer)).await;
        }
        COMPACTION => {
            let (release, receiver) = model_release();
            let child = Child::require(
                root,
                vec![
                    wide_text_turn(),
                    // The compaction summary side request: parked so the parent
                    // can kill this child while the side request is in flight.
                    vec![
                        FakeStep::ParkUntilReleased(receiver),
                        started(),
                        text(r#"{"goal":"compact summary","constraints_and_preferences":[],"progress":{"done":[],"in_progress":[],"blocked":[]},"key_decisions":[],"next_steps":[],"critical_context":[]}"#),
                        done(ModelFinishReason::Stop),
                    ],
                    vec![
                        started(),
                        text("after compaction"),
                        done(ModelFinishReason::Stop),
                    ],
                ],
                false,
                true,
            )
            .await;
            // Retire substantial original input without making generated
            // output periodic enough to trigger the generation guard.
            child.submit(&format!("go: {}", WIDE_TEXT.repeat(8)));
            child.log.wait_settled(1).await;
            rendezvous("settled");
            let runtime = child.runtime().clone();
            let compaction = tokio::spawn(async move { runtime.compact_context(None, None).await });
            child.wait_model_parked().await;
            rendezvous("summary-in-flight");
            release.send_replace(true);
            let outcome = compaction.await.expect("the compaction task joins");
            note(&format!("compaction:{}", describe(&outcome)));
            child.submit("after compaction");
            child.log.wait_settled(2).await;
            note("post-compaction-settled");
        }
        LIVE_RESOURCE_EDIT => {
            let call = read_call("call-read-live", SKILL_FILE);
            let child = Child::require(
                root,
                vec![
                    wide_text_turn(),
                    calling_turn(&call),
                    vec![started(), text("continued"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("go");
            child.log.wait_settled(1).await;
            // The runtime is idle and R1 is durably recorded in the first
            // request snapshot: the parent now edits every resource on disk.
            rendezvous("first-attempt-settled");
            child.submit("read the skill");
            child.log.wait_settled(2).await;
            note("settled");
        }
        COLD_RESUME | COLD_RESUME_READ => {
            let first = if scenario == COLD_RESUME_READ {
                calling_turn(&read_call("call-read-cold", SKILL_FILE))
            } else {
                wide_text_turn()
            };
            let child = Child::require(
                root,
                vec![
                    first,
                    vec![started(), text("resumed"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            note(&format!(
                "recovery:{:?}",
                child.runtime().recovery().resume()
            ));
            child.submit("after reopen");
            child.log.wait_settled(1).await;
            note("settled");
        }
        COMPOSE_ONLY => {
            let composed = Child::compose(root, vec![wide_text_turn()], false, true).await;
            match composed {
                Ok(_) => note("compose:ok"),
                Err(error) => note(&format!("compose:err:{error}")),
            }
        }
        INBOUND_ONLY => {
            // Composition alone. The runtime is never activated, so accepted
            // inbound can never be adopted by this process.
            let paths = lab_paths(root);
            let launch = paths.resolve();
            let runtime_config = launch.config().clone();
            let adapter: Arc<dyn crate::model::ModelAdapter> = Arc::new(FakeModel::new(Vec::new()));
            let registry = fixture_registry(
                &[FixtureModel::text(
                    MODEL,
                    ModelProtocol::OpenAiChatCompletions,
                )],
                &ScriptedAdapterFactory::new(adapter),
            );
            let controller = Arc::new(
                crate::runtime::local_storage::ProductController::acquire(&launch.runtime_root)
                    .unwrap(),
            );
            let artifacts_root = controller.root().join("sessions/ses_0199c989-03a0-7000-8000-000000000001/conversations/conv_0199c989-03a0-7000-8000-000000000001");
            let core = LocalConversationCore::compose_from_config(
                &launch,
                &LocalRuntimeDependencies::default(),
                registry,
                runtime_config.clone(),
                SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    model: Some(runtime_config.initial_model().clone().clone()),
                    ..SessionPersistentState::from_input(
                        &crate::local_runtime::SessionConfigInput::new(std::path::PathBuf::from(
                            "/",
                        )),
                    )
                },
                ConversationId::new(CONVERSATION),
                artifacts_root,
                super::harness::lab_database(controller.root()),
                controller,
            )
            .await
            .expect("compose the FND-06 child runtime");
            let accepted = core
                .tool_runtime()
                .durable_store()
                .accept_inbound(crate::durable::InboundDraft {
                    message_id: None,
                    source: crate::message::types::UserSource::Human,
                    kind: crate::message::types::InboundKind::Message,
                    content: user_text("never adopted"),
                    timestamp: chrono::Utc::now(),
                    correlation: None,
                })
                .expect("accept the inbound message");
            note(&format!("accepted:{}", accepted.message_id));
            // The claim is that a *live* process which never activated its
            // runtime never adopts. Holding the composed core proves exactly
            // that; releasing it would only prove that a torn-down runtime
            // adopts nothing.
            park_owning(core).await;
        }
        SECOND_TURN => {
            let child = Child::require(
                root,
                vec![
                    wide_text_turn(),
                    vec![started(), text("second"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("first");
            child.log.wait_settled(1).await;
            // The first turn is durably answered and its attempt is durably
            // terminal. The second message is submitted from a quiescent
            // runtime, so the only durable transitions left are its own.
            rendezvous("first-attempt-settled");
            child.submit("second");
            park_owning(child).await;
        }
        STREAMING_INBOUND => {
            let (release, receiver) = model_release();
            let child = Child::require(
                root,
                vec![
                    vec![
                        started(),
                        wide_text_chunk(),
                        FakeStep::ParkUntilReleased(receiver),
                        text(" tail"),
                        done(ModelFinishReason::Stop),
                    ],
                    vec![started(), text("second"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("go");
            // The first stream is provably open: the model is parked mid-stream
            // and the publication plane already released frames.
            child.wait_model_parked().await;
            child.submit("while streaming");
            rendezvous("second-inbound-accepted");
            release.send_replace(true);
            // The second inbound is adopted at the running attempt's next safe
            // boundary, so this stays one attempt with two model turns.
            child.log.wait_settled(1).await;
            note("settled");
        }
        BACKGROUND_STATUS => {
            let call = ScriptedCall {
                id: "call-bash-status",
                tool_id: "tool-bash",
                name: "bash",
                arguments: serde_json::json!({
                    "command": "sleep 300",
                    "run_in_background": true
                }),
            };
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("started"), done(ModelFinishReason::Stop)],
                    vec![
                        started(),
                        text("second answer"),
                        done(ModelFinishReason::Stop),
                    ],
                ],
                false,
                true,
            )
            .await;
            child.submit("start the background command");
            child.log.wait_settled(1).await;
            // The second turn's Agent Status is composed while the execution
            // is durably owned and live, so the historical status fact names
            // it. That is what makes the reopened lineage's status a real
            // proof: the same runtime that would list a live execution lists
            // none.
            child.submit("what is running");
            child.log.wait_settled(2).await;
            note("settled");
            park_owning(child).await;
        }
        TODO_STATUS_TURN => {
            super::harness::write_runtime_config_with_todo(root);
            let call = ScriptedCall {
                id: "call-todo-status",
                tool_id: crate::tools::todo::TODO_TOOL_ID,
                name: "todo_write",
                arguments: serde_json::json!({
                    "todos": [{"content": "Keep the Todo reminder durable", "status": "pending"}]
                }),
            };
            let child = Child::require(
                root,
                vec![
                    calling_turn(&call),
                    vec![started(), text("continued"), done(ModelFinishReason::Stop)],
                ],
                false,
                true,
            )
            .await;
            child.submit("create a Todo");
            child.log.wait_settled(1).await;
            note("settled");
            park_owning(child).await;
        }
        SESSION_FORK | SESSION_BRANCH => {
            let bash = ScriptedCall {
                id: "call-bash-lineage",
                tool_id: "tool-bash",
                name: "bash",
                arguments: serde_json::json!({
                    "command": "sleep 300",
                    "run_in_background": true
                }),
            };
            let delegate = ScriptedCall {
                id: "call-subagent-lineage",
                tool_id: "tool-subagent",
                name: "subagent",
                arguments: serde_json::json!({
                    "agent": "explore",
                    "description": "Inspect workspace note",
                    "prompt": "inspect the workspace note"
                }),
            };
            let (child, supervisor) = compose_session_child(
                root,
                0,
                vec![
                    calling_turn(&bash),
                    vec![
                        started(),
                        text("background started"),
                        done(ModelFinishReason::Stop),
                    ],
                    calling_turn(&delegate),
                    vec![started(), text("delegated"), done(ModelFinishReason::Stop)],
                    vec![
                        started(),
                        text("the background task is still running"),
                        done(ModelFinishReason::Stop),
                    ],
                    vec![
                        started(),
                        text("acknowledged"),
                        done(ModelFinishReason::Stop),
                    ],
                    // Exactly six scripts for exactly four attempts: the two
                    // owning turns take two model turns each, the subagent
                    // terminal notice and the final human turn one each.
                ],
                false,
            )
            .await;

            // The ownership facts and their identities are committed **first**,
            // so everything they wrote into canonical history lands inside the
            // prefix the cut will copy rather than behind it. That is the whole
            // point of the row: the destination inherits the *words* naming a
            // live execution and a real subagent child, and must inherit none
            // of the ownership.
            let mut peer = child.stage_live_subagent_child(root, "exit 0");
            child.submit("own the work");
            child.log.wait_settled(1).await;

            // The `subagent` tool returns as soon as the child is running, so
            // this attempt settles without the child having answered anything.
            child.submit("delegate the task");
            child.log.wait_settled(2).await;
            // Only now is the delegation answered. The terminal notice is
            // therefore published into an idle conversation and can only be
            // adopted as a turn of its own — there is no running attempt for it
            // to be drained into at a safe boundary, so the attempt count below
            // is exact rather than racing the publication.
            answer_subagent_delegation(&mut peer).await;
            child.log.wait_settled(3).await;

            // This turn's Agent Status is composed while `exec_1` is live. It
            // is also the cut boundary, so what the destination copies is
            // everything strictly before it: both tool results naming the
            // source's execution and subagent identities, the `UserSource::Agent`
            // message the child itself produced, and two Agent Status messages
            // naming the running execution.
            child.submit("what is running");
            child.log.wait_settled(4).await;

            let (revision, boundary) = human_boundary(&child, 3);
            let outcome = if scenario == SESSION_FORK {
                supervisor
                    .controller
                    .fork_session(
                        &supervisor.session_id,
                        Some(&supervisor.node_id),
                        revision,
                        &boundary,
                    )
                    .await
            } else {
                supervisor
                    .controller
                    .branch_session_node(
                        &supervisor.session_id,
                        &supervisor.node_id,
                        revision,
                        &boundary,
                    )
                    .await
            };
            note(&format!("cut:{}", describe(&outcome)));
            // Only reached when no publication boundary was armed. The process
            // now waits for its death still owning the whole composition, so
            // nothing can settle from this side.
            park_owning((child, peer, supervisor)).await;
        }
        SESSION_RESUME => {
            // Deliberately a plain turn that starts **nothing**. The copied
            // history names a live background execution and a real subagent
            // child; the only honest way to show those words were never
            // resolved into ownership is for this lineage to own nothing at
            // all while answering normally.
            let (child, supervisor) = compose_session_child(
                root,
                1,
                vec![vec![
                    started(),
                    text("resumed on the cut lineage"),
                    done(ModelFinishReason::Stop),
                ]],
                false,
            )
            .await;
            note(&format!(
                "recovery:{:?}",
                child.runtime().recovery().resume()
            ));
            child.submit("continue on the cut lineage");
            child.log.wait_settled(1).await;
            note("settled");
            park_owning((child, supervisor)).await;
        }
        SESSION_TITLE => {
            let (child, supervisor) = compose_session_child(
                root,
                0,
                vec![vec![
                    started(),
                    text("Generated title"),
                    done(ModelFinishReason::Stop),
                ]],
                false,
            )
            .await;
            park_owning((child, supervisor)).await;
        }
        SESSION_TITLE_AFTER_RUNTIME => {
            let (child, supervisor) = compose_session_child(
                root,
                0,
                vec![vec![
                    started(),
                    text("Generated title"),
                    done(ModelFinishReason::Stop),
                ]],
                false,
            )
            .await;
            let before = child.runtime().title_metadata_for_test();
            assert!(before.first_human_position.is_none());
            assert!(matches!(
                &before.opening_preview,
                crate::runtime::observation::OpeningUserPreview::Observed { preview: Some(_) }
            ));
            child
                .runtime()
                .append_title_source_for_test(&title_source_message(
                    "msg_0199c989-03a0-7000-8000-000000000003",
                    crate::message::types::UserSource::Human,
                ));
            let after = child.runtime().title_metadata_for_test();
            assert_eq!(after.first_human_position, Some(2));
            assert_eq!(after.opening_preview, before.opening_preview);
            assert_eq!(after.human_activity_at, before.human_activity_at);
            child.runtime().join_title_for_test().await;
            assert_eq!(child.model.requests().len(), 1);
            note("title-after-runtime:published");
            park_owning((child, supervisor)).await;
        }
        SESSION_TITLE_RECOVER_INERT => {
            let (child, supervisor) = compose_session_child(root, 0, Vec::new(), false).await;
            park_owning((child, supervisor)).await;
        }
        SESSION_TITLE_REOPEN => {
            let (child, supervisor) = compose_session_child(root, 0, Vec::new(), false).await;
            child.runtime().join_title_for_test().await;
            child
                .headless
                .shutdown()
                .await
                .expect("cold Title recovery quiesces");
            assert!(
                child.model.requests().is_empty(),
                "consumed Title source never enters provider after reopen"
            );
            note("title-reopen:idle:shutdown-ok");
            park_owning((child, supervisor)).await;
        }
        AUXILIARY_REOPEN => {
            let child = Child::require(root, Vec::new(), false, true).await;
            assert!(matches!(
                child.runtime().recovery().resume(),
                crate::runtime::recovery::ResumeDisposition::PendingInboundOnly
            ));
            child
                .headless
                .shutdown()
                .await
                .expect("cold auxiliary recovery quiesces");
            assert!(
                child.model.requests().is_empty(),
                "historical auxiliary work never enters an adapter after reopen"
            );
            note("auxiliary-reopen:idle:shutdown-ok");
            park_owning(child).await;
        }
        HOOK_PROMPT | RESUME_HOOK_PROMPT => {
            hook_prompt_recovery(root, scenario == RESUME_HOOK_PROMPT).await;
        }
        RESUME_STOP_CANCEL | RESUME_STOP_STEER => {
            recovered_stop_competitor(root, scenario == RESUME_STOP_CANCEL).await;
        }
        RESUME_IDLE | RESUME_STOP_SETTLED => {
            // Nothing is submitted here. A recovery-permitted continuation,
            // when an independent durable answer obligation allows one, is
            // therefore distinguishable from new inbound work. The
            // Issue #130 externally-started dead-tool case intentionally has
            // no such continuation: it remains terminal and cannot recover
            // the dead attempt's process-local PostToolBatch marker.
            let child = Child::require(
                root,
                vec![vec![
                    started(),
                    text("continued"),
                    done(ModelFinishReason::Stop),
                ]],
                false,
                true,
            )
            .await;
            if scenario == RESUME_STOP_SETTLED {
                child.runtime().attempt_settlement(0).await;
                note("stop-settled");
            }
            note(&format!(
                "recovery:{:?}",
                child.runtime().recovery().resume()
            ));
            park_owning(child).await;
        }
        SESSION_PROJECTION => {
            // Isolate the first request's permission reminder by disabling the
            // optional Agent Status context contribution.
            let path = lab_paths(root).config;
            let mut document: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            document["agent"]["plugins"]["agent_status"]["enabled"] = toml::Value::Boolean(false);
            crate::launch_fixture::write_document(
                &path,
                &toml::to_string_pretty(&document).unwrap(),
            );
            // The parent may kill the child at admission or inside the catalog
            // commit. In the catalog case, establish that the request's context
            // has committed before the publisher can enter its own commit.
            let (child, supervisor) =
                compose_session_child(root, 0, vec![vec![FakeStep::ParkUntilCancelled]], true)
                    .await;
            let publication = (std::env::var(process_death::GATE_ENV).as_deref()
                == Ok("before:publish_display_preview"))
            .then(|| publication_test_support::arm(&supervisor.session_id));
            child.submit("the projection subject");
            if let Some(publication) = publication {
                child.wait_model_parked().await;
                publication.release();
            }
            park_owning((child, supervisor)).await;
        }
        SCRIPT_START | SCRIPT_RESUME | SCRIPT_REOPEN => {
            let child = Child::require(root, Vec::new(), false, true).await;
            if scenario == SCRIPT_START {
                child.submit("run script");
            }
            if scenario != SCRIPT_REOPEN {
                child.log.wait_settled(1).await;
            }
            note("settled");
            park_owning(child).await;
        }
        WORKFLOW_RUN_START => {
            let composed = compose_workflow_emulator_child(root, true).await;
            composed
                .0
                .runtime()
                .submit_inbound(user_text("workflow conformance request"))
                .await
                .expect("accept workflow inbound message");
            park_owning(composed).await;
        }
        WORKFLOW_RUN_REOPEN => {
            let composed = compose_workflow_emulator_child(root, false).await;
            if let Some(registry) = composed.0.runtime().subagent_registry() {
                registry.wait_recovery_reconciliation().await;
            }
            let live = composed.0.runtime().tool_runtime().workflows().snapshot();
            assert!(
                live.runs.is_empty(),
                "reopened runtime must never invent a phantom live workflow run: {live:?}"
            );
            let _recovery = composed.0.runtime().recovery();
            note(&format!("workflow-reopen:live_runs={}", live.runs.len()));
            park_owning(composed).await;
        }
        other => panic!("unknown FND-06 scenario {other}"),
    }
}

/// Composes one workflow-capable child runtime over the external `ProviderEmulator`
/// HTTP/SSE binding (`ModelBindingRegistry::new`) and real `rustx` child executable.
async fn compose_workflow_emulator_child(
    root: &Path,
    client: bool,
) -> (
    HeadlessConversationRuntime,
    Option<event_recorder::ObserverTask>,
    Arc<Log>,
) {
    let paths = lab_paths(root);
    let launch = paths.try_resolve().expect("resolve workflow lab launch");
    let runtime_config = launch.config().clone();
    let child_program = rustx_process_supervisor::invocation::companion_binary("rustx");
    assert!(
        child_program.is_file(),
        "workflow crash child requires built `rustx` binary at {}",
        child_program.display()
    );
    let dependencies = LocalRuntimeDependencies {
        child_program: Some(child_program),
        ..LocalRuntimeDependencies::default()
    };
    let registry = crate::model::invocation::ModelBindingRegistry::new(
        launch
            .models
            .resolve(&launch.credentials)
            .expect("resolve emulator model catalog"),
    )
    .expect("construct emulator model bindings");
    let state = SessionPersistentState {
        session_config: None,
        session_resources: None,
        model: Some(runtime_config.initial_model().clone()),
        ..SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
            root.join("workspace"),
        ))
    };
    let controller = Arc::new(
        crate::runtime::local_storage::ProductController::acquire(&launch.runtime_root)
            .expect("acquire lab controller"),
    );
    let artifacts_root = controller.root().join(
        "sessions/ses_0199c989-03a0-7000-8000-000000000001/conversations/conv_0199c989-03a0-7000-8000-000000000001",
    );
    let core = LocalConversationCore::compose_from_config(
        &launch,
        &dependencies,
        registry,
        runtime_config,
        state,
        ConversationId::new(CONVERSATION),
        artifacts_root,
        super::harness::lab_database(controller.root()),
        controller,
    )
    .await
    .expect("compose emulator workflow child runtime");
    let log = Log::new();
    *log.runtime.lock().expect("fixture runtime") = Some(core.runtime().clone());
    let observer = client
        .then(|| event_recorder::bind(&core, Arc::clone(&log), false).expect("bind observer"));
    (core.into_headless(), observer, log)
}

async fn hook_prompt_recovery(root: &Path, reopen: bool) {
    use crate::durable::hooks::HookSubmissionStatus;
    let child = Child::require(root, vec![short_text_turn()], false, true).await;
    let runtime = child.runtime();
    if !reopen {
        let content = user_text("rejected human input");
        let _result = runtime
            .vet_turn_input(PROMPT_ID, &content, None, true)
            .await;
    }
    let key = format!("app-server:{PROMPT_ID}");
    let store = runtime.store();
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        loop {
            if matches!(
                store.hook_submission_status(&key).unwrap(),
                Some(HookSubmissionStatus::Rejected { .. })
            ) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("recovered input gate reaches a durable decision");
    assert!(runtime.lookup_input(PROMPT_ID).unwrap().is_none());
    note("prompt-rejected");
    park_owning(child).await;
}

async fn recovered_stop_competitor(root: &Path, cancel: bool) {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    let (pause, before, _) = StartBoundaryPause::install(true, false);
    let mut before = before.unwrap();
    let child = Child::compose_lineage(
        root,
        vec![short_text_turn()],
        false,
        true,
        None,
        Some(Box::new(|runtime| {
            runtime
                .coordinator_probe()
                .lock()
                .unwrap()
                .get_or_insert_with(Default::default)
                .start_boundary_pause = Some(pause);
        })),
    )
    .await
    .unwrap();
    before.await_park(1).await;
    let runtime = child.runtime();
    let attempt = runtime.input_target().expect("surviving Stop Attempt");
    if cancel {
        runtime.cancel_current_attempt(&attempt).unwrap();
    } else {
        runtime
            .start_or_steer_vetted(
                user_text("intervening human"),
                Some(&attempt),
                "recovered-steer",
                None,
            )
            .unwrap();
    }
    before.release();
    if !cancel {
        before.await_park(2).await;
        before.release();
    }
    runtime.attempt_settlement(0).await;
    note("stop-settled");
    park_owning(child).await;
}

/// The model watch proves recovery admitted an attempt. The exit gate proves
/// cancellation settled and cleared its named owner before any next frontier.
async fn recovered_interrupt(root: &Path, scenario: &str) {
    use crate::goal::{GoalControl, GoalMutation, GoalPhase};
    use crate::runtime::conversation_runtime::Gate;
    use crate::runtime::identity::AttemptId;
    use crate::runtime::recovery::ResumeDisposition;

    let child = Child::require(root, vec![vec![FakeStep::ParkUntilCancelled]], false, true).await;
    let runtime = child.runtime();
    let goal = runtime.goal_view().unwrap().unwrap().current;
    let expected = if scenario == HUMAN_RECOVER_INTERRUPT {
        None
    } else {
        Some(goal.as_ref().unwrap().reference.clone())
    };
    assert_eq!(
        runtime.recovery().resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: expected }
    );
    child.wait_model_parked().await;
    let attempt = AttemptId::for_conversation(
        runtime.conversation_id(),
        runtime.recovery().next_attempt_ordinal(),
    );

    // An edit can wake idle admission even while the model is parked. Block
    // those wakeups for stale/Human cases, whose newer Active Goal is valid.
    let admission = Arc::new(Gate::default());
    let admission_release = (scenario != GOAL_RECOVER_INTERRUPT).then(|| admission.arm_scoped());
    runtime.install_admission_gate(admission);
    let before = match scenario {
        GOAL_RECOVER_STALE_INTERRUPT => runtime
            .control_goal(GoalControl::Mutate {
                expected: goal.unwrap().reference,
                mutation: GoalMutation::Edit {
                    objective: "New authority must survive old recovered work".into(),
                },
            })
            .unwrap()
            .current
            .unwrap(),
        HUMAN_RECOVER_INTERRUPT => runtime
            .control_goal(GoalControl::Create {
                objective: "Unrelated Active Goal".into(),
                budget: 3,
            })
            .unwrap()
            .current
            .unwrap(),
        _ => goal.unwrap(),
    };
    let exit = Arc::new(Gate::default());
    let exit_release = exit.arm_scoped();
    runtime.install_residency_probe(None, Some(exit.clone()));
    assert_eq!(runtime.cancel_current_attempt(&attempt).unwrap(), attempt);
    tokio::task::spawn_blocking(move || exit.wait_entered())
        .await
        .unwrap();
    assert!(!runtime.has_current_attempt());
    let after = runtime.goal_view().unwrap().unwrap().current.unwrap();
    if scenario == GOAL_RECOVER_INTERRUPT {
        assert_eq!(after.phase, GoalPhase::Paused);
        assert_eq!(
            after.autonomous_rounds_consumed,
            before.autonomous_rounds_consumed
        );
        assert_eq!(after.reference.revision, before.reference.revision + 1);
        // Exercise the real admission owner repeatedly after settlement, while
        // Running. Paused must forbid a new round without relying on a delay.
        for _ in 0..8 {
            runtime.admit_now_for_test();
        }
        assert_eq!(runtime.goal_view().unwrap().unwrap().current, Some(after));
        assert!(!runtime.has_current_attempt());
    } else {
        assert_eq!(
            after, before,
            "stale or non-Goal cancellation cannot mutate current authority"
        );
    }
    assert_eq!(child.model.requests().len(), 1);
    let mut shutdown = Box::pin(runtime.shutdown());
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    drop(exit_release);
    drop(admission_release);
    shutdown.await.unwrap();
    note("recovered-interrupt-proved");
    park_owning(child).await;
}

/// This fixture never stages an IPC peer or writes physical evidence. The
/// ordinary rustx child owns composition, canonical Delegate acceptance, drain,
/// and the receipt. The parent's process-death gate owns the crash interleaving.
#[derive(Debug)]
struct PhysicalFixtureIdentities;
impl crate::runtime::identity::UuidV7Generator for PhysicalFixtureIdentities {
    fn next_uuid(&self) -> uuid::Uuid {
        uuid::Uuid::parse_str("0199c989-03a0-7000-8000-000000000001").unwrap()
    }
}

async fn real_subagent_scenario(root: &Path, scenario: &str) {
    let publication_failure = scenario == REAL_SUBAGENT_PUBLICATION_FAILURE;
    let answer_gate = crate::boundary_suites::common::HeaderGate::new();
    let response_gate = answer_gate.clone();
    let provider =
        crate::boundary_suites::common::FixtureServer::start_with_body(move |_, _, _| {
            let reply = crate::boundary_suites::common::sse_fixture(
                "openai_chat",
                "subagent_child_answer.sse",
            );
            if publication_failure {
                reply.with_header_gate(response_gate.clone())
            } else {
                reply
            }
        })
        .await;
    let config = root.join("rustx.toml");
    let mut document: serde_json::Value =
        crate::toml_authoring::parse(&std::fs::read(&config).unwrap()).unwrap();
    document["providers"]["fixture"]["base_url"] = serde_json::json!(provider.url("/v1"));
    crate::launch_fixture::write_document(&config, &toml::to_string_pretty(&document).unwrap());
    let reopening = matches!(
        scenario,
        REOPEN_SUBAGENT_SETTLEMENT | REOPEN_SUBAGENT_RESUME
    );
    if !reopening {
        // Publish the real Session catalog before composing its fixed-identity
        // runtime so deletion is exercised against ordinary ownership facts.
        SessionCatalog::create_with_identities(
            &root.join("private"),
            &SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
                root.join("workspace"),
            )),
            Arc::new(PhysicalFixtureIdentities),
        )
        .unwrap();
    }
    let call = ScriptedCall {
        id: "call-real-subagent",
        tool_id: "tool-subagent",
        name: "subagent",
        arguments: serde_json::json!({ "agent": "explore", "description": "Count workspace files", "prompt": "count the workspace files" }),
    };
    let final_turn = || {
        vec![
            started(),
            text("parent complete"),
            done(ModelFinishReason::Stop),
        ]
    };
    let scripts = if reopening {
        vec![final_turn(), final_turn(), final_turn()]
    } else {
        vec![
            calling_turn(&call),
            final_turn(),
            final_turn(),
            final_turn(),
        ]
    };
    // The relay checks the child startup Session against the authenticated
    // Client. Use the same catalog authority for this crash fixture's runtime
    // and its Client reservation.
    let (child, _lineage) = compose_session_child(root, 0, scripts, false).await;
    let registry = child.runtime().subagent_registry().expect("Agent registry");
    let agent_id = if reopening {
        let listing = registry.list_agents(1);
        assert_eq!(listing.matched, 1, "one exact recovered durable Agent");
        listing.agents[0].0.agent_id.clone()
    } else {
        child.submit("delegate a real physical child");
        let (agent_id, activation_id) =
            accepted_creation(&child.log, child.runtime(), &ToolCallId::new(call.id)).await;
        let listing = registry.list_agents(2);
        assert_eq!(listing.matched, 1, "one exact durable Agent");
        let (agent, activation) = &listing.agents[0];
        assert_eq!(agent.agent_id, agent_id, "the created Agent is registered");
        assert_eq!(agent.latest_activation, activation_id);
        assert_eq!(activation.subagent_id, activation_id);
        assert_eq!(
            activation.origin.tool_call_id(),
            Some(&ToolCallId::new(call.id))
        );
        agent_id
    };
    if publication_failure {
        answer_gate.wait_entered().await;
        assert_eq!(
            provider.attempt_count(),
            1,
            "one real child provider request"
        );
        // The child is held after its real provider request. A real SQLite
        // trigger now rejects only this parent's terminal publication event;
        // no receipt or terminal fact is supplied by this fixture.
        let database =
            root.join("private/sessions/ses_0199c989-03a0-7000-8000-000000000001/store.sqlite");
        let database = rusqlite::Connection::open(database).unwrap();
        database.execute_batch("CREATE TRIGGER reject_subagent_terminal BEFORE INSERT ON entries WHEN json_extract(NEW.event_json, '$.event.type') = 'subagent_terminal_published' BEGIN SELECT RAISE(FAIL, 'test terminal publication unavailable'); END;").unwrap();
        answer_gate.release();
        assert!(matches!(
            registry.wait_agent(&agent_id).await,
            Err(crate::runtime::subagent::AgentControlError::Settlement)
        ));
        let agent = registry.agent_snapshot(&agent_id).unwrap();
        assert_eq!(
            agent.state,
            crate::runtime::subagent::AgentState::Unavailable
        );
        database
            .execute_batch("DROP TRIGGER reject_subagent_terminal;")
            .unwrap();
        note(&format!(
            "physical-publication-failed:{}:{}:{}",
            agent.agent_id, agent.conversation_id, agent.latest_activation
        ));
        park_owning((child, provider)).await;
    }
    if reopening {
        registry.wait_recovery_reconciliation().await;
    }
    registry
        .wait_agent(&agent_id)
        .await
        .expect("Agent physical settlement");
    assert_eq!(provider.attempt_count(), u64::from(!reopening));
    let agent = registry.agent_snapshot(&agent_id).unwrap();
    assert_eq!(agent.state, crate::runtime::subagent::AgentState::Inactive);
    assert_eq!(registry.with_goal_idle(|| true), Some(true));
    note(&format!(
        "physical-agent:{}:{}:{}",
        agent.agent_id, agent.conversation_id, agent.latest_activation
    ));
    if matches!(scenario, REAL_SUBAGENT_RESUME | REOPEN_SUBAGENT_RESUME) {
        let accepted = registry
            .send_message(
                &agent_id,
                "follow up after physical settlement",
                crate::runtime::subagent::AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    crate::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new(),
                ),
                crate::runtime::cancellation::CancellationSignal::new(),
            )
            .await
            .expect("resumed canonical Delegate acceptance");
        assert_ne!(accepted.activation_id, agent.latest_activation);
        note(&format!(
            "physical-resumed:{}:{}",
            accepted.agent_id, accepted.activation_id
        ));
        if reopening {
            // The retained profile still names the crashed fixture's endpoint.
            // Prove fresh Delegate acceptance/identity, then explicitly drain
            // that activation without relying on a replacement provider.
            let settled = registry
                .interrupt_agent(&agent_id)
                .await
                .expect("resumed physical settlement");
            assert_eq!(settled.agent_id, accepted.agent_id);
            if let Some(captured) = settled.activation_id {
                assert_eq!(captured, accepted.activation_id);
                assert!(settled.outcome.is_some_and(|outcome| outcome.is_settled()));
            }
            let inactive = registry.agent_snapshot(&agent_id).unwrap();
            assert_eq!(inactive.latest_activation, accepted.activation_id);
            assert_eq!(
                inactive.state,
                crate::runtime::subagent::AgentState::Inactive
            );
            assert_eq!(registry.with_goal_idle(|| true), Some(true));
        } else {
            registry
                .wait_agent(&agent_id)
                .await
                .expect("resumed settlement");
        }
    }
    if reopening {
        child
            .headless
            .shutdown()
            .await
            .expect("recovered runtime shutdown");
        note("physical-reopened:idle:shutdown-ok");
    } else {
        note("physical-settled");
    }
    park_owning((child, provider)).await;
}
