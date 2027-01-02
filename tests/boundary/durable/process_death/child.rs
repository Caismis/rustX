//! The child side of the FND-06 conformance harness.
//!
//! A child is a real runtime process: it composes the same
//! [`LocalConversationCore`] the `rustx` binary composes — the real
//! `SessionDriver`, the real durable `SQLite` authority, the real Tool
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

pub(super) mod deferred;
mod event_recorder;

use crate::launch_fixture::LaunchFixture;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::super::super::support::fake::{
    FakeModel, FakeStep, ScriptedCall, model_release, tool_call_events,
};
use super::super::super::support::model::{FixtureModel, ScriptedAdapterFactory, fixture_registry};
use crate::local_runtime::session_display_projection::publication_test_support;
use crate::runtime::driver::SessionDriver;
use crate::runtime::identity::{
    AgentId, ConversationId, MessageId, SessionId, SubagentId, ToolCallId, ToolId,
};
use crate::runtime::observation::PendingObservations;
use crate::runtime::process_death;
use crate::session_execution_support::ExecutionFixture;
use rustx::local_runtime::composition::{
    HeadlessSessionDriver, LocalConversationCore, LocalRuntimeDependencies,
};
use rustx::local_runtime::config::CurrentRuntimeConfig;
use rustx::local_runtime::session::{SessionCatalog, SessionPersistentState};
use rustx::local_runtime::session_controller::SessionController;
use rustx_declarations::model::protocol::ModelProtocol;
use rustx_events::runtime::interaction::ApprovalDecision;
use rustx_events::runtime::interaction::InteractionResponse;
use rustx_events::types::RuntimeEvent;
use rustx_model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use rustx_model::event::ModelEvent;
use rustx_session::working_set::SurfaceRevision;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{ContentBlockIndex, UserContentBlock};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::tools::types::{ToolCallStart, ToolInvocationId};

use super::ROOT_ENV;
use super::harness::{CONVERSATION, MODEL};

pub(crate) const ORDINARY_START: &str = "ordinary_start";
pub(crate) const CORRECTIVE_START: &str = "corrective_start";
pub(crate) const CORRECTIVE_REPEAT: &str = "corrective_repeat";
pub(crate) const ORDINARY_REOPEN: &str = "ordinary_reopen";
pub(crate) const TEXT_TURN: &str = "text_turn";
pub(crate) const HELD_TEXT: &str = "held_text";
pub(crate) const REJECTED_TOOL_TURN: &str = "rejected_tool_turn";
pub(crate) const GOAL_ROUND: &str = "goal_round";
pub(crate) const GOAL_REOPEN_PAUSED: &str = "goal_reopen_paused";
pub(crate) const GOAL_RECOVER_INTERRUPT: &str = "goal_recover_interrupt";
pub(crate) const GOAL_RECOVER_STALE_INTERRUPT: &str = "goal_recover_stale_interrupt";
pub(crate) const HUMAN_RECOVER_INTERRUPT: &str = "human_recover_interrupt";
pub(crate) const TEXT_TURN_NO_CLIENT: &str = "text_turn_no_client";
pub(crate) const TERMINAL_ONLY_TURN: &str = "terminal_only_turn";
pub(crate) const STRUCTURAL_FAILURE: &str = "structural_failure";
pub(crate) const WORKFLOW_TOOL_TURN: &str = "workflow_tool_turn";
pub(crate) const TOOL_TURN: &str = "tool_turn";
pub(crate) const TOOL_EFFECT: &str = "tool_effect";
pub(crate) const HOOK_MIXED_BATCH: &str = "hook_mixed_batch";
pub(crate) const QUESTION_WITH_READ: &str = "question_with_read";
pub(crate) const QUESTION_START: &str = "question_start";
pub(crate) const QUESTION_RESUME: &str = "question_resume";
pub(crate) const TOOL_APPROVAL: &str = "tool_approval";
pub(crate) const TOOL_APPROVAL_REJOIN: &str = "tool_approval_rejoin";
pub(crate) const TOOL_APPROVAL_CLOSED: &str = "tool_approval_closed";
pub(crate) const TOOL_MIXED_APPROVAL: &str = "tool_mixed_approval";
pub(crate) const TOOL_APPROVAL_PENDING: &str = "tool_approval_pending";
pub(crate) const TOOL_CONTINUATION_INBOUND: &str = "tool_continuation_inbound";
pub(crate) const BACKGROUND_TOOL: &str = "background_tool";
pub(crate) const SUBAGENT_TOOL: &str = "subagent_tool";
pub(crate) const SUBAGENT_SETTLED: &str = "subagent_settled";
pub(crate) const REAL_SUBAGENT_SETTLED: &str = "real_subagent_settled";
/// A real child settles, but `SQLite` rejects all terminal publication attempts.
pub(crate) const REAL_SUBAGENT_PUBLICATION_FAILURE: &str = "real_subagent_publication_failure";
pub(crate) const REAL_SUBAGENT_RESUME: &str = "real_subagent_resume";
pub(crate) const REOPEN_SUBAGENT_SETTLEMENT: &str = "reopen_subagent_settlement";
pub(crate) const REOPEN_SUBAGENT_RESUME: &str = "reopen_subagent_resume";

pub(crate) const OVERFLOW_RETRY: &str = "overflow_retry";
pub(crate) const REBUILD_COMBINED: &str = "rebuild_combined";
pub(crate) const REBUILD_OVERFLOW: &str = "rebuild_overflow";
pub(crate) const REBUILD_SUMMARY: &str = "rebuild_summary";
pub(crate) const COMPACTION: &str = "compaction";
pub(crate) const AUXILIARY_REOPEN: &str = "auxiliary_reopen";
pub(crate) const SESSION_TITLE: &str = "session_title";
pub(crate) const SESSION_TITLE_AFTER_RUNTIME: &str = "session_title_after_runtime";
pub(crate) const SESSION_TITLE_RECOVER_INERT: &str = "session_title_recover_inert";
pub(crate) const SESSION_TITLE_REOPEN: &str = "session_title_reopen";
pub(crate) const LIVE_RESOURCE_EDIT: &str = "live_resource_edit";
pub(crate) const SCRIPT_REOPEN: &str = "script_reopen";
pub(crate) const SCRIPT_START: &str = "script_start";
pub(crate) const SCRIPT_RESUME: &str = "script_resume";
pub(crate) const WORKFLOW_RUN_START: &str = "workflow_run_start";
pub(crate) const WORKFLOW_DELIVERY_START: &str = "workflow_delivery_start";
pub(crate) const WORKFLOW_RUN_REOPEN: &str = "workflow_run_reopen";
pub(crate) const COLD_RESUME: &str = "cold_resume";
pub(crate) const UNRESOLVED_CARRYOVER: &str = "unresolved_carryover";
pub(crate) const INTERNAL_RETRY_SUCCESS: &str = "internal_retry_success";
pub(crate) const COLD_RESUME_READ: &str = "cold_resume_read";
pub(crate) const COMPOSE_ONLY: &str = "compose_only";
pub(crate) const INBOUND_ONLY: &str = "inbound_only";
pub(crate) const INBOUND_CORRELATION: &str = "app-server:lost-reply";
pub(crate) const SECOND_TURN: &str = "second_turn";
pub(crate) const STREAMING_INBOUND: &str = "streaming_inbound";
pub(crate) const FORK_ID: uuid::Uuid = uuid::uuid!("85963ba6-2482-48c9-a383-a472b1fc0e6c");
pub(crate) const SESSION_FORK: &str = "session_fork";
pub(crate) const SESSION_BRANCH: &str = "session_branch";
pub(crate) const SESSION_RESUME: &str = "session_resume";
pub(crate) const SESSION_PROJECTION: &str = "session_projection";
pub(crate) const BACKGROUND_STATUS: &str = "background_status";
pub(crate) const RETIRE_ORPHANS: &str = "retire_orphans";
pub(crate) const STAGED_TEXT: &str = "staged_text";
pub(crate) const RESET_BATCHES: &str = "reset_batches";
pub(crate) const RESUME_RESET_BATCHES: &str = "resume_reset_batches";
pub(crate) const MALFORMED_BATCHES: &str = "malformed_batches";
pub(crate) const STEER_AFTER_TOOLS: &str = "steer_after_tools";
pub(crate) const TODO_STATUS_TURN: &str = "todo_status_turn";
pub(crate) const RESUME_IDLE: &str = "resume_idle";
pub(crate) const RESUME_STOP_SETTLED: &str = "resume_stop_settled";
pub(crate) const PROMPT_EDIT: &str = "prompt_edit";
pub(crate) const PROMPT_STEER: &str = "prompt_steer";
pub(crate) const HOOK_PROMPT: &str = "hook_prompt";
pub(crate) const RESUME_HOOK_PROMPT: &str = "resume_hook_prompt";
pub(crate) const PROMPT_ID: &str = "0199c989-03a0-7000-8000-000000000632";
pub(crate) const RESUME_STOP_CANCEL: &str = "resume_stop_cancel";
pub(crate) const RESUME_STOP_STEER: &str = "resume_stop_steer";

const WIDE_TEXT: &str = "FND-06 streamed publication payload. ..........................................................................................................................................................................................................................................";

pub(crate) const SKILL_FILE: &str = ".agents/skills/alpha/SKILL.md";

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

async fn park_owning<T>(_owner: T) -> ! {
    note("idle");
    std::thread::spawn(process_death::orphan_watchdog);
    loop {
        std::future::pending::<()>().await;
    }
}

#[derive(Debug, Clone)]
enum Seen {
    Event(Box<RuntimeEvent>),
    InteractionPending,
}

struct Log {
    seen: Mutex<Vec<Seen>>,
    notify: tokio::sync::Notify,
    runtime: Mutex<Option<SessionDriver>>,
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

async fn accepted_creation(
    log: &Log,
    runtime: &SessionDriver,
    call: &ToolCallId,
) -> (AgentId, SubagentId, ToolInvocationId) {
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
        result.status == rustx_transcript::tools::types::ToolExecutionStatus::Success,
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
            rustx_transcript::tools::types::ToolResultContent::Json { value } => Some(value),
            _ => None,
        })
        .expect("an accepted creation result is structured");
    let (sequence, receipt) = accepted["native_receipts"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, row)| row["tool_id"] == "tool-agent__spawn")
        .expect("accepted creation has a native child receipt");
    let sequence: u32 = sequence.parse().unwrap();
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
                            if matches!(origin.invocation_id(), Some(ToolInvocationId::Programmatic { child_sequence, .. }) if *child_sequence == sequence)
                    )
                }),
        );
        cursor = page.next_sequence;
    }
    let [
        RuntimeEvent::SubagentOwnershipCommitted {
            child_agent_id,
            subagent_id,
            task_name: Some(name),
            admitted_authority: Some(authority),
            origin,
            ..
        },
    ] = owned.as_slice()
    else {
        panic!("expected exactly one matching ownership fact: {owned:#?}")
    };
    assert_eq!(name.as_str(), receipt["result"]["agent_id"]);
    assert_eq!(child_agent_id, authority);
    (
        child_agent_id.clone(),
        subagent_id.clone(),
        origin.invocation_id().unwrap().clone(),
    )
}

fn lab_paths(root: &Path) -> LaunchFixture {
    LaunchFixture {
        config: root.join("rustx.toml"),
        startup_session: rustx::local_runtime::StartupSession::Empty,
        workspace: root.join("workspace"),
        runtime_root: root.join("private"),
    }
}

type BeforeActivation = Box<dyn FnOnce(&SessionDriver) + Send>;

struct Child {
    _observer: Option<event_recorder::ObserverTask>,
    headless: HeadlessSessionDriver,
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
    fn runtime(&self) -> &SessionDriver {
        self.headless.runtime()
    }

    async fn compose(
        root: &Path,
        scripts: Vec<Vec<FakeStep>>,
        approve: bool,
        client: bool,
    ) -> Result<Self, String> {
        Self::compose_lineage(root, scripts, approve, client, None, None).await
    }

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
        let scenario = std::env::var(super::SCENARIO_ENV).unwrap_or_default();
        let adapter: Arc<dyn rustx_host::adapter::ModelAdapter> =
            if scenario.starts_with("deferred_") {
                Arc::new(deferred::Provider {
                    path: root.to_owned(),
                    scenario: scenario.clone(),
                })
            } else {
                model.clone()
            };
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
            model: Some(if scenario == deferred::GONE {
                crate::model::session::SessionModelConfig::of(
                    rustx_declarations::model::catalog::ModelRef::parse("fixture/removed").unwrap(),
                )
            } else {
                runtime_config.initial_model().clone()
            }),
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
            Arc::new(rustx_transcript::runtime::types::SystemClock),
            registry,
            runtime_config,
            state,
            conversation_id,
            artifacts_root,
            &database_path,
            access,
            crate::local_runtime::composition::McpInitialSubmission::default(),
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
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

    async fn wait_model_parked(&self) {
        let mut parked = self.model.parked();
        parked
            .wait_for(|parked| *parked)
            .await
            .expect("the scripted model park watch stays open");
    }
}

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
    let controller =
        SessionController::open(&paths.runtime_root).expect("open the native Session owner");
    let access = controller
        .acquire_session(&session_id, None)
        .await
        .expect("an active Session lineage");
    let node = access.node.clone();
    let artifacts_root = access.allocation_path.clone();
    let projection_session = arm_projection.then(|| session_id.clone());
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
        Some(Box::new(move |runtime: &SessionDriver| {
            if matches!(
                scenario.as_str(),
                SESSION_TITLE | SESSION_TITLE_AFTER_RUNTIME
            ) {
                let source = if scenario == SESSION_TITLE_AFTER_RUNTIME {
                    rustx_transcript::message::types::UserSource::Runtime
                } else {
                    rustx_transcript::message::types::UserSource::Human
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
            Box::new(move |runtime: &SessionDriver| {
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
    source: rustx_transcript::message::types::UserSource,
) -> rustx_transcript::message::types::MessageBlock {
    rustx_transcript::message::types::MessageBlock::User(
        rustx_transcript::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: user_text("the title subject"),
            source,
            kind: rustx_transcript::message::types::InboundKind::Message,
            timestamp: None,
        },
    )
}

struct SessionLineage {
    controller: SessionController,
    session_id: rustx::local_runtime::SessionId,
    node_id: rustx::local_runtime::SessionNodeId,
}

fn human_boundary(child: &Child, nth: usize) -> (SurfaceRevision, MessageId) {
    let (revision, messages) = child
        .runtime()
        .historical_head_snapshot()
        .expect("the canonical head snapshot");
    let id = messages
        .iter()
        .filter_map(|message| match message {
            rustx_transcript::message::types::MessageBlock::User(user)
                if user.kind == rustx_transcript::message::types::InboundKind::Message
                    && user.source == rustx_transcript::message::types::UserSource::Human =>
            {
                Some(user.id.clone())
            }
            _ => None,
        })
        .nth(nth - 1)
        .unwrap_or_else(|| panic!("the canonical head holds a {nth}th human message"));
    (revision, id)
}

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

fn script_call(id: &'static str, name: &str, arguments: &serde_json::Value) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id: rustx_transcript::tools::types::CODE_MODE_TOOL_ID,
        name: "codemode",
        arguments: serde_json::json!({"code":format!("return await tools.{name}({arguments});")}),
    }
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

fn malformed_turn() -> Vec<FakeStep> {
    vec![
        started(),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError::malformed_tool_proposal(
                rustx_model::error::MalformedToolProposalSource::ProviderDeclared,
                "invalid proposal at fixture boundary",
            ),
        }),
    ]
}
fn overflow_turn() -> Vec<FakeStep> {
    vec![
        started(),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::ContextWindowExceeded,
                message: "context window exceeded".into(),
                retry_disposition: ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: Some(rustx_model::error::ContextOverflowReport {
                    reported_input_tokens: None,
                    context_limit: None,
                }),
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }),
    ]
}

fn summary_text() -> FakeStep {
    text(
        r#"{"goal":"compact summary","constraints_and_preferences":[],"progress":{"done":[],"in_progress":[],"blocked":[]},"key_decisions":[],"next_steps":[],"critical_context":[],"retrieval_cues":[]}"#,
    )
}

fn wide_text_chunk() -> FakeStep {
    text(&format!("{WIDE_TEXT}{}", ".".repeat(65_536)))
}

fn wide_text_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        text(" tail"),
        done(ModelFinishReason::Stop),
    ]
}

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

fn retryable_unresolved_output_turn() -> Vec<FakeStep> {
    vec![
        started(),
        wide_text_chunk(),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::Transport,
                message: "connection interrupted after partial retry output".to_owned(),
                retry_disposition: ModelRetryDisposition::Transient,
                retry_after_ms: Some(325),
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }),
    ]
}

fn retry_success_turn() -> Vec<FakeStep> {
    vec![
        started(),
        text("accepted after internal retries"),
        done(ModelFinishReason::Stop),
    ]
}

fn undeclared_turn(id: &'static str) -> Vec<FakeStep> {
    calling_turn(&ScriptedCall {
        id,
        tool_id: rustx_transcript::tools::types::UNDECLARED_TOOL_ID,
        name: "no_such_tool",
        arguments: serde_json::json!({}),
    })
}

fn short_text_turn() -> Vec<FakeStep> {
    vec![started(), text("ok"), done(ModelFinishReason::Stop)]
}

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

fn calling_turn(call: &ScriptedCall) -> Vec<FakeStep> {
    let mut steps = vec![started(), wide_text_chunk()];
    steps.extend(call_steps(1, call));
    steps.push(done(ModelFinishReason::ToolCalls));
    steps
}

fn question_call() -> ScriptedCall {
    ScriptedCall {
        id: "call-question",
        tool_id: "tool-ask-user",
        name: "ask_user_question",
        arguments: serde_json::json!({"questions":[{"id":"note","question":"Which route?"}]}),
    }
}

async fn run_questionnaire(root: &Path, start: bool) {
    let mut turns = Vec::new();
    if start {
        turns.push(calling_turn(&question_call()));
    }
    turns.push(wide_text_turn());
    let child = Child::require(root, turns, false, true).await;
    if start {
        child.submit("ask for the route");
    }
    child
        .log
        .wait_for(|seen| {
            terminal_count(seen) == 1
                || seen
                    .iter()
                    .any(|entry| matches!(entry, Seen::InteractionPending))
        })
        .await;
    if let Some(header) = child.runtime().pending_interaction_headers().pop() {
        let route = if start {
            "initial-route"
        } else {
            "replacement-route"
        };
        let response = serde_json::from_value(serde_json::json!({
            "type":"questionnaire","response":{"type":"submitted","value":{"answers":[
                {"question_index":0,"answer":{"type":"text","value":{"value":route}}}
            ]}}
        }))
        .unwrap();
        child
            .runtime()
            .respond_interaction(&header.interaction, response)
            .await
            .unwrap();
    }
    child.log.wait_settled(1).await;
    assert!(
        !start,
        "initial execution bypassed its requested death boundary"
    );
    note("settled");
    park_owning(child).await;
}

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
            report: Some(rustx_events::runtime::subagent::ChildReportSource::new(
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

fn describe<T: std::fmt::Debug, E: std::fmt::Debug>(result: &Result<T, E>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("{error:?}"),
    }
}

pub(crate) fn run(scenario: &str) -> ! {
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("a FND-06 lab root"));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the child tokio runtime");
    runtime.block_on(Box::pin(scenario_body(&root, scenario)));
    idle()
}

#[allow(clippy::too_many_lines)]
async fn scenario_body(root: &Path, scenario: &str) {
    match scenario {
        WORKFLOW_TOOL_TURN => {
            let path = super::harness::lab_database(&root.join("private"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let store =
                rustx_session::Session::open(ConversationId::new(CONVERSATION), &path).unwrap();
            store.initialize(&[]).unwrap();
            crate::agent::execution::workflow_tool_turn(Arc::new(store)).await;
        }
        name if name.starts_with("deferred_") => deferred::run(root, scenario).await,
        GOAL_REOPEN_PAUSED => {
            let child = Child::require(root, vec![], false, true).await;
            let runtime = child.runtime();
            assert!(runtime.store().dispatch_state(None).unwrap().task.is_none());
            let before = runtime.goal_view().unwrap().unwrap().current.unwrap();
            assert_eq!(before.phase, rustx_transcript::goal::GoalPhase::Paused);
            assert_eq!(before.autonomous_rounds_consumed, 1);
            for _ in 0..8 {
                runtime.admit_now_for_test();
            }
            assert!(!runtime.has_current_attempt());
            assert_eq!(
                child.model.requests(),
                [] as [rustx_model::types::ModelRequest; 0]
            );
            runtime.shutdown().await.unwrap();
            assert_eq!(runtime.goal_view().unwrap().unwrap().current, Some(before));
            assert_eq!(
                child.model.requests(),
                [] as [rustx_model::types::ModelRequest; 0]
            );
            note("reopened-paused-proved");
            park_owning(child).await;
        }
        GOAL_ROUND => {
            let child =
                Child::require(root, vec![vec![FakeStep::ParkUntilCancelled]], false, true).await;
            child
                .runtime()
                .control_goal(rustx_events::goal_lifecycle::GoalControl::Create {
                    objective: "Deliver after the durable round frontier".to_owned(),
                    budget: 2,
                })
                .unwrap();
            park_owning(child).await;
        }
        GOAL_RECOVER_INTERRUPT | GOAL_RECOVER_STALE_INTERRUPT | HUMAN_RECOVER_INTERRUPT => {
            recovered_interrupt(root, scenario).await;
        }
        ORDINARY_START | ORDINARY_REOPEN | CORRECTIVE_START | CORRECTIVE_REPEAT => {
            let mut scripts = vec![short_text_turn()];
            if matches!(scenario, CORRECTIVE_START | CORRECTIVE_REPEAT) {
                scripts.insert(0, malformed_turn());
            }
            let child = Child::require(root, scripts, false, true).await;
            if matches!(scenario, ORDINARY_START | CORRECTIVE_START) {
                child.submit("go");
            }
            child.runtime().attempt_settlement(0).await;
            let requests = child.model.requests();
            assert_eq!(requests.len(), 1);
            note(&format!(
                "request:{}",
                serde_json::to_string(&requests[0]).unwrap()
            ));
            park_owning(child).await;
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
        TOOL_TURN | TOOL_EFFECT => {
            let (call, prompt) = if scenario == TOOL_EFFECT {
                (
                    ScriptedCall {
                        id: "call-effect",
                        tool_id: "tool-bash",
                        name: "bash",
                        arguments: serde_json::json!({"command": "printf x >> effects"}),
                    },
                    "record one effect",
                )
            } else {
                (read_call("call-read-1", "note.txt"), "read the note")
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
            child.submit(prompt);
            child.log.wait_settled(1).await;
            note("settled");
        }
        QUESTION_WITH_READ => {
            let mut steps = vec![started()];
            steps.extend(call_steps(0, &question_call()));
            steps.extend(call_steps(1, &read_call("early-read", "note.txt")));
            steps.push(done(ModelFinishReason::ToolCalls));
            let child = Child::require(root, vec![steps], false, true).await;
            child.submit("ask and read independently");
            child
                .log
                .wait_for(|seen| {
                    seen.iter().any(|entry| {
                        matches!(entry, Seen::Event(event) if matches!(
                    &**event, RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                    if tool_call_id.as_str() == "early-read"))
                    })
                })
                .await;
            std::fs::write(root.join("workspace/read-complete"), "").unwrap();
            child.log.wait_settled(1).await;
        }
        QUESTION_START | QUESTION_RESUME => {
            run_questionnaire(root, scenario == QUESTION_START).await;
        }
        TOOL_APPROVAL_CLOSED => {
            let child = Child::require(root, vec![wide_text_turn()], false, true).await;
            assert_eq!(child.runtime().pending_interaction_headers().len(), 0);
            note("closed");
        }
        TOOL_APPROVAL_REJOIN => {
            let child = Child::require(root, vec![wide_text_turn()], false, true).await;
            child
                .log
                .wait_for(|seen| {
                    terminal_count(seen) == 1
                        || seen
                            .iter()
                            .any(|entry| matches!(entry, Seen::InteractionPending))
                })
                .await;
            if let Some(header) = child.runtime().pending_interaction_headers().pop() {
                rendezvous(&format!("approval:{}", header.interaction.interaction_id));
                child
                    .runtime()
                    .respond_interaction(
                        &header.interaction,
                        InteractionResponse::Approval {
                            decision: ApprovalDecision::Allow,
                        },
                    )
                    .await
                    .unwrap();
            }
            child.log.wait_settled(1).await;
            note("settled");
        }
        TOOL_MIXED_APPROVAL => {
            let mut steps = vec![started(), wide_text_chunk()];
            for (index, id, path) in [
                (1, "call-one", ".env.local"),
                (2, "call-two", ".env.production"),
            ] {
                steps.extend(call_steps(
                    index,
                    &ScriptedCall {
                        id,
                        tool_id: "tool-write",
                        name: "write",
                        arguments: serde_json::json!({"path":path, "content":"x"}),
                    },
                ));
            }
            steps.push(done(ModelFinishReason::ToolCalls));
            let child = Child::require(root, vec![steps], false, true).await;
            child.submit("approve two independent writes");
            child
                .log
                .wait_for(|seen| {
                    seen.iter()
                        .filter(|e| matches!(e, Seen::InteractionPending))
                        .count()
                        == 2
                })
                .await;
            let pending = child.runtime().pending_interaction_headers();
            note(&format!(
                "approval:{}",
                pending[0].interaction.interaction_id
            ));
            child
                .runtime()
                .respond_interaction(
                    &pending[1].interaction,
                    InteractionResponse::Approval {
                        decision: ApprovalDecision::Allow,
                    },
                )
                .await
                .unwrap();
            child.log.wait_settled(1).await;
        }
        TOOL_APPROVAL | TOOL_APPROVAL_PENDING => {
            let call = ScriptedCall {
                id: "call-write-approval-1",
                tool_id: "tool-write",
                name: "write",
                arguments: serde_json::json!({
                    "path": ".env.local",
                    "content": "x".repeat(70 * 1024)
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
            note("approval-composed");
            child.submit("probe approval");
            if scenario == TOOL_APPROVAL_PENDING {
                child
                    .log
                    .wait_for(|seen| {
                        seen.iter()
                            .any(|entry| matches!(entry, Seen::InteractionPending))
                    })
                    .await;
                let header = child.runtime().pending_interaction_headers().pop().unwrap();
                note(&format!("approval:{}", header.interaction.interaction_id));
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
            let call = script_call(
                "call-subagent-1",
                "agent__spawn",
                &serde_json::json!({
                    "profile": "explore", "task": "inspect the workspace note"
                }),
            );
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
                answer_subagent_delegation(&mut peer).await;
            }
            child.log.wait_settled(1).await;
            note("settled");
            park_owning((child, peer)).await;
        }
        REBUILD_OVERFLOW | REBUILD_SUMMARY => {
            let mut steps = vec![
                vec![started(), summary_text(), done(ModelFinishReason::Stop)],
                short_text_turn(),
            ];
            if scenario == REBUILD_OVERFLOW {
                steps.insert(0, overflow_turn());
            }
            let child = Child::require(root, steps, false, true).await;
            child.runtime().attempt_settlement(0).await;
            park_owning(child).await;
        }
        OVERFLOW_RETRY | REBUILD_COMBINED => {
            let (release, receiver) = model_release();
            let child = Child::require(
                root,
                vec![
                    wide_text_turn(),
                    if scenario == REBUILD_COMBINED {
                        malformed_turn()
                    } else {
                        overflow_turn()
                    },
                    vec![started(), summary_text(), done(ModelFinishReason::Stop)],
                    vec![FakeStep::ParkUntilReleased(receiver)],
                ],
                false,
                true,
            )
            .await;
            child.submit(&format!("go: {}", WIDE_TEXT.repeat(8)));
            child.log.wait_settled(1).await;
            child.submit("continue after overflow");
            child.wait_model_parked().await;
            note("corrected-request");
            park_owning((child, release)).await;
        }
        COMPACTION => {
            let (release, receiver) = model_release();
            let child = Child::require(
                root,
                vec![
                    wide_text_turn(),
                    vec![
                        FakeStep::ParkUntilReleased(receiver),
                        started(),
                        summary_text(),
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
            note(
                if child.runtime().store().open_work().unwrap().task.is_none() {
                    "attached:empty"
                } else {
                    "attached:task"
                },
            );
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
            let paths = lab_paths(root);
            let launch = paths.resolve();
            let runtime_config = launch.config().clone();
            let adapter: Arc<dyn rustx_host::adapter::ModelAdapter> =
                Arc::new(FakeModel::new(Vec::new()));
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
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: None,
                    source: rustx_transcript::message::types::UserSource::Human,
                    kind: rustx_transcript::message::types::InboundKind::Message,
                    content: user_text("never adopted"),
                    timestamp: chrono::Utc::now(),
                    correlation: Some(INBOUND_CORRELATION.into()),
                })
                .expect("accept the inbound message");
            note(&format!("accepted:{}", accepted.message_id));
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
            child.wait_model_parked().await;
            child.submit("while streaming");
            rendezvous("second-inbound-accepted");
            release.send_replace(true);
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
            child.submit("what is running");
            child.log.wait_settled(2).await;
            note("settled");
            park_owning(child).await;
        }
        STAGED_TEXT | RESET_BATCHES => {
            let (release, receiver) = model_release();
            let mut turns = Vec::new();
            if scenario == RESET_BATCHES {
                turns.extend(["unknown-1", "unknown-2"].map(undeclared_turn));
            }
            turns.push(vec![
                started(),
                text("answered"),
                FakeStep::ParkUntilReleased(receiver),
                done(ModelFinishReason::Stop),
            ]);
            if scenario == RESET_BATCHES {
                turns.push(undeclared_turn("unknown-3"));
            }
            turns.push(short_text_turn());
            let child = Child::require(root, turns, false, true).await;
            child.submit("go");
            child.wait_model_parked().await;
            child.submit("continue");
            if scenario == STAGED_TEXT {
                child
                    .runtime()
                    .store()
                    .accept_inbound(rustx_session::InboundDraft {
                        message_id: None,
                        source: rustx_transcript::message::types::UserSource::Runtime,
                        kind: rustx_transcript::message::types::ProducerTrigger::Actionable
                            .inbound_kind(),
                        content: user_text("producer result"),
                        timestamp: chrono::Utc::now(),
                        correlation: Some("producer:1".into()),
                    })
                    .unwrap();
            }
            release.send_replace(true);
            child.log.wait_settled(1).await;
            if scenario == STAGED_TEXT {
                let requests = child.model.requests();
                assert_eq!(requests.len(), 2);
                note(&format!(
                    "request:{}",
                    serde_json::to_string(&requests[1]).unwrap()
                ));
            } else {
                note("settled");
            }
            park_owning(child).await;
        }
        RESUME_RESET_BATCHES => {
            let child = Child::require(
                root,
                vec![undeclared_turn("unknown-3"), short_text_turn()],
                false,
                true,
            )
            .await;
            child.runtime().attempt_settlement(0).await;
            note("settled");
            park_owning(child).await;
        }
        MALFORMED_BATCHES => {
            let turns = ["unknown-1", "unknown-2", "unknown-3"].map(undeclared_turn);
            let child = Child::require(root, turns.into(), false, true).await;
            child.submit("try unknown tools");
            child.log.wait_settled(1).await;
            note("settled");
            park_owning(child).await;
        }
        TODO_STATUS_TURN | STEER_AFTER_TOOLS => {
            let call = script_call(
                "call-todo-status",
                "todo_write",
                &serde_json::json!({
                    "todos": [{"content": "Keep the Todo reminder durable", "status": "pending"}]
                }),
            );
            let mut turns = vec![calling_turn(&call)];
            let rewrite = ScriptedCall {
                id: "call-todo-rewrite",
                ..call
            };
            for next in std::iter::once(rewrite).chain(
                [
                    "read-1", "read-2", "read-3", "read-4", "read-5", "read-6", "read-7",
                ]
                .map(|id| read_call(id, "note.txt")),
            ) {
                let mut steps = vec![started()];
                steps.extend(call_steps(0, &next));
                steps.push(done(ModelFinishReason::ToolCalls));
                turns.push(steps);
            }
            let steering = (scenario == STEER_AFTER_TOOLS).then(|| {
                let (release, receiver) = model_release();
                let last = turns.last_mut().unwrap();
                last.insert(last.len() - 1, FakeStep::ParkUntilReleased(receiver));
                release
            });
            turns.push(short_text_turn());
            let child = Child::require(root, turns, false, true).await;
            child.submit("create a Todo");
            if let Some(release) = steering {
                child.wait_model_parked().await;
                child.submit("steer after the seventh read");
                release.send_replace(true);
            }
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
            let delegate = script_call(
                "call-subagent-lineage",
                "agent__spawn",
                &serde_json::json!({
                    "profile": "explore", "task": "inspect the workspace note"
                }),
            );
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
                ],
                false,
            )
            .await;

            let mut peer = child.stage_live_subagent_child(root, "exit 0");
            child.submit("own the work");
            child.log.wait_settled(1).await;

            child.submit("delegate the task");
            child.log.wait_settled(2).await;
            answer_subagent_delegation(&mut peer).await;
            child.log.wait_settled(3).await;

            child.submit("what is running");
            child.log.wait_settled(4).await;

            let (revision, boundary) = human_boundary(&child, 3);
            let outcome = if scenario == SESSION_FORK {
                supervisor
                    .controller
                    .fork_session(
                        FORK_ID,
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
            park_owning((child, peer, supervisor)).await;
        }
        SESSION_RESUME => {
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
            note(
                if child.runtime().store().open_work().unwrap().task.is_none() {
                    "attached:empty"
                } else {
                    "attached:task"
                },
            );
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
                    rustx_transcript::message::types::UserSource::Human,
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
            assert!(
                child
                    .runtime()
                    .store()
                    .dispatch_state(None)
                    .unwrap()
                    .task
                    .is_none()
            );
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
        PROMPT_EDIT => {
            let child = Child::require(root, vec![short_text_turn()], false, true).await;
            let runtime = child.runtime();
            let pending = runtime
                .store()
                .accept_inbound(rustx_session::InboundDraft {
                    message_id: None,
                    source: rustx_transcript::message::types::UserSource::Human,
                    kind: rustx_transcript::message::types::InboundKind::QueuedMessage,
                    content: user_text("obsolete revision"),
                    timestamp: chrono::Utc::now(),
                    correlation: None,
                })
                .unwrap();
            let expected = rustx_session::PendingInboundRef {
                sequence: pending.sequence,
                revision: 0,
            };
            let _gate = runtime
                .vet_pending_edit(
                    &expected,
                    "approved revision",
                    rustx_session::hooks::edit_correlation(PROMPT_ID).unwrap(),
                )
                .await
                .unwrap();
            park_owning(child).await;
        }
        PROMPT_STEER => {
            let (release, receiver) = model_release();
            let child = Child::require(
                root,
                vec![vec![started(), FakeStep::ParkUntilReleased(receiver)]],
                false,
                true,
            )
            .await;
            let runtime = child.runtime();
            runtime.submit_inbound(user_text("first")).await.unwrap();
            child.wait_model_parked().await;
            let target = runtime.current_peer_attempt().unwrap();
            let _gate = runtime
                .vet_turn_input(
                    &rustx_session::inbox::input_correlation(PROMPT_ID).unwrap(),
                    &user_text("steer"),
                    Some(&target),
                    false,
                )
                .await
                .unwrap();
            park_owning((child, release)).await;
        }
        HOOK_PROMPT | RESUME_HOOK_PROMPT => {
            hook_prompt_recovery(root, scenario == RESUME_HOOK_PROMPT).await;
        }
        RESUME_STOP_CANCEL | RESUME_STOP_STEER => {
            recovered_stop_competitor(root, scenario == RESUME_STOP_CANCEL).await;
        }
        RETIRE_ORPHANS => {
            let durable = super::harness::Lab::durable_at(
                &ConversationId::new(CONVERSATION),
                &super::harness::lab_database(&root.join("private")),
            );
            durable.recover();
            note("retired");
        }
        RESUME_IDLE | RESUME_STOP_SETTLED => {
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
            } else if std::env::var_os(process_death::GATE_ENV).is_none() {
                if child.runtime().has_current_attempt() {
                    child.runtime().attempt_settlement(0).await;
                }
                assert!(
                    child
                        .runtime()
                        .store()
                        .dispatch_state(None)
                        .unwrap()
                        .task
                        .is_none()
                );
            }
            park_owning(child).await;
        }
        SESSION_PROJECTION => {
            let path = lab_paths(root).config;
            let mut document: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            document["agent"]["context"]["time"]["enabled"] = toml::Value::Boolean(false);
            crate::launch_fixture::write_document(
                &path,
                &toml::to_string_pretty(&document).unwrap(),
            );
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
        scenario @ (WORKFLOW_RUN_START | WORKFLOW_DELIVERY_START) => {
            let composed =
                compose_workflow_emulator_child(root, true, scenario == WORKFLOW_DELIVERY_START)
                    .await;
            composed
                .0
                .runtime()
                .submit_inbound(user_text("workflow conformance request"))
                .await
                .expect("accept workflow inbound message");
            park_owning(composed).await;
        }
        WORKFLOW_RUN_REOPEN => {
            let composed = compose_workflow_emulator_child(root, false, false).await;
            if let Some(registry) = composed.0.runtime().subagent_registry() {
                registry.wait_recovery_reconciliation().await;
            }
            let live = composed.0.runtime().tool_runtime().workflows().snapshot();
            assert!(
                live.runs.is_empty(),
                "reopened runtime must never invent a phantom live workflow run: {live:?}"
            );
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
    with_execution: bool,
) -> (
    HeadlessSessionDriver,
    Option<event_recorder::ObserverTask>,
    Arc<Log>,
    Option<ExecutionFixture>,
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
    let execution = with_execution.then(|| ExecutionFixture::new(&paths.workspace));
    let database = super::harness::lab_database(controller.root());
    let access =
        crate::runtime::local_storage::ConversationAccess::start(controller, &artifacts_root)
            .expect("acquire workflow conversation");
    let core = LocalConversationCore::compose_with_access(
        &launch,
        &dependencies,
        Arc::new(rustx_transcript::runtime::types::SystemClock),
        registry,
        runtime_config,
        state,
        ConversationId::new(CONVERSATION),
        artifacts_root,
        &database,
        Arc::new(access),
        crate::local_runtime::composition::McpInitialSubmission::default(),
        &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        &[],
        execution.as_ref().map(|fixture| fixture.scope.clone()),
        None,
    )
    .await
    .expect("compose emulator workflow child runtime");
    let log = Log::new();
    *log.runtime.lock().expect("fixture runtime") = Some(core.runtime().clone());
    let observer = client
        .then(|| event_recorder::bind(&core, Arc::clone(&log), false).expect("bind observer"));
    (core.into_headless(), observer, log, execution)
}

async fn hook_prompt_recovery(root: &Path, reopen: bool) {
    use rustx_session::hooks::HookSubmissionStatus;
    let child = Child::require(root, vec![short_text_turn()], false, true).await;
    let runtime = child.runtime();
    if !reopen {
        let content = user_text("rejected human input");
        let _result = runtime
            .vet_turn_input(
                &rustx_session::inbox::input_correlation(PROMPT_ID).unwrap(),
                &content,
                None,
                true,
            )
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
                rustx_session::inbox::input_correlation("recovered-steer").unwrap(),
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

async fn recovered_interrupt(root: &Path, scenario: &str) {
    use crate::runtime::driver::Gate;
    use {
        rustx_events::goal_lifecycle::{GoalControl, GoalMutation},
        rustx_transcript::goal::GoalPhase,
    };

    let child = Child::require(root, vec![vec![FakeStep::ParkUntilCancelled]], false, true).await;
    let runtime = child.runtime();
    let goal = runtime.goal_view().unwrap().unwrap().current;
    child.wait_model_parked().await;
    let attempt = runtime.input_target().expect("active recovered attempt");
    let task = runtime
        .store()
        .open_work()
        .unwrap()
        .task
        .expect("attached input");
    assert_eq!(goal.is_none(), scenario == HUMAN_RECOVER_INTERRUPT);
    assert_eq!(task.attempt.as_ref(), Some(&attempt));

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

#[derive(Debug)]
struct PhysicalFixtureIdentities;
impl crate::runtime::identity::UuidV7Generator for PhysicalFixtureIdentities {
    fn next_uuid(&self) -> uuid::Uuid {
        uuid::Uuid::parse_str("0199c989-03a0-7000-8000-000000000001").unwrap()
    }
}

async fn real_subagent_scenario(root: &Path, scenario: &str) {
    let reopening = matches!(
        scenario,
        REOPEN_SUBAGENT_SETTLEMENT | REOPEN_SUBAGENT_RESUME
    );
    if !reopening {
        SessionCatalog::create_with_identities(
            &root.join("private"),
            &SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
                root.join("workspace"),
            )),
            Arc::new(PhysicalFixtureIdentities),
        )
        .unwrap();
    }
    let call = script_call(
        "call-real-subagent",
        "agent__spawn",
        &serde_json::json!({ "profile": "explore", "task": "count the workspace files" }),
    );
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
    let (child, _lineage) = compose_session_child(root, 0, scripts, false).await;
    let registry = child.runtime().subagent_registry().expect("Agent registry");
    let agent_id = if reopening {
        let listing = registry.list_agents(1);
        assert_eq!(listing.matched, 1, "one exact recovered durable Agent");
        listing.agents[0].0.agent_id.clone()
    } else {
        child.submit("delegate a real physical child");
        let (agent_id, activation_id, invocation_id) =
            accepted_creation(&child.log, child.runtime(), &ToolCallId::new(call.id)).await;
        let listing = registry.list_agents(2);
        assert_eq!(listing.matched, 1, "one exact durable Agent");
        let (agent, activation) = &listing.agents[0];
        assert_eq!(agent.agent_id, agent_id, "the created Agent is registered");
        assert_eq!(agent.latest_activation, activation_id);
        assert_eq!(activation.subagent_id, activation_id);
        assert_eq!(activation.origin.invocation_id(), Some(&invocation_id));
        agent_id
    };
    if scenario == REAL_SUBAGENT_PUBLICATION_FAILURE {
        note("physical-publication-pending");
        assert!(matches!(
            registry.wait_agent(&agent_id).await,
            Err(crate::runtime::subagent::AgentControlError::Settlement)
        ));
        let agent = registry.agent_snapshot(&agent_id).unwrap();
        assert_eq!(
            agent.state,
            crate::runtime::subagent::AgentState::Unavailable
        );
        note(&format!(
            "physical-publication-failed:{}:{}:{}",
            agent.agent_id, agent.conversation_id, agent.latest_activation
        ));
        park_owning(child).await;
    }
    if reopening {
        registry.wait_recovery_reconciliation().await;
    }
    registry
        .wait_agent(&agent_id)
        .await
        .expect("Agent physical settlement");
    let agent = registry.agent_snapshot(&agent_id).unwrap();
    assert_eq!(agent.state, crate::runtime::subagent::AgentState::Inactive);
    let assert_idle = async || {
        assert_eq!(registry.unproven_settlements(), []);
        let mut activity = registry.activity_changes();
        loop {
            activity.borrow_and_update();
            if registry.with_goal_idle(|| ()).is_some() {
                return;
            }
            activity.changed().await.unwrap();
        }
    };
    assert_idle().await;
    let identity = format!(
        "physical-agent:{}:{}:{}",
        agent.agent_id, agent.conversation_id, agent.latest_activation
    );
    if matches!(scenario, REAL_SUBAGENT_RESUME | REOPEN_SUBAGENT_RESUME) {
        rendezvous(&identity);
        let accepted = registry
            .send_message(
                &agent_id,
                "follow up after physical settlement",
                rustx_events::runtime::subagent::AgentActivationOrigin::ClientControl,
                crate::runtime::subagent::ActivationPermissions::new(
                    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                    &std::collections::BTreeMap::new(),
                ),
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .await
            .expect("resumed canonical Delegate acceptance");
        assert_ne!(accepted.activation_id, agent.latest_activation);
        note(&format!(
            "physical-resumed:{}:{}",
            accepted.agent_id, accepted.activation_id
        ));
        if reopening {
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
            assert_idle().await;
        } else {
            registry
                .wait_agent(&agent_id)
                .await
                .expect("resumed settlement");
        }
    } else {
        note(&identity);
    }
    if scenario == REOPEN_SUBAGENT_SETTLEMENT {
        let report = rustx_session::subagent_facts::terminal_message_id(&agent.latest_activation);
        if !child
            .runtime()
            .durable_ledger()
            .unwrap()
            .iter()
            .any(|message| message.id() == &report)
        {
            child.log.wait_for(|seen| seen.iter().any(|entry| {
                matches!(entry, Seen::Event(event) if matches!(
                    &**event, RuntimeEvent::InboundTurnAdopted { message_ids } if message_ids.contains(&report)
                ))
            })).await;
        }
        if child.runtime().has_current_attempt() {
            child.log.wait_settled(1).await;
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
    park_owning(child).await;
}
