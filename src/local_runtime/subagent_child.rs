//! The subagent child runtime driver (Issue #60): the `rustx
//! --subagent-child` internal mode.
//!
//! The child is a real rustX runtime — the same `ConversationRuntime`,
//! Agent Loop, Context Assembly, Tool Plane, and `ModelAdapter` as an
//! interactive session — composed headlessly from the typed
//! `SubagentChildSpec` that arrives over the control channel. The driver
//! itself is a thin bounded loop:
//!
//! ```text
//! fd 0 (inherited reliable control channel)
//!   -> Hello(spec)      version handshake; mismatch exits before compose
//!   -> dispatcher       the ONE owner of both raw transports from here on
//!   -> compose          the real runtime stack, deny-by-construction, and
//!                       cancellable owned work (Issue #145)
//!   -> Ready            composition and activation complete; live
//!                       inspection transport is optional
//!   -> Delegate(task)   the task enters through the child's ORDINARY
//!                       durable inbound path (UserSource::Agent(parent))
//!   -> observe          the attempt's canonical terminal event
//!   -> Result(candidate) exactly once, bounded
//!   -> drain + exit
//!
//! fd 1 (inherited disposable observation channel, Issue #178)
//!   -> Activity frames only, latest-value; its stall or loss is
//!      diagnostics-only and never delays or evidences control traffic
//! ```
//!
//! # One control dispatcher (Issue #145)
//!
//! Only the `Hello` version handshake reads the raw control `UnixStream`
//! directly: it must be decided before anything at all is composed.
//! Everything after it goes through `ChildControlDispatcher`, the single
//! owner of both inherited transports, because the child now also creates
//! supervised process units that must offer their containment anchors to
//! the parent concurrently with `Delegate`/`Cancel`/`Result` traffic, and
//! because live activity rides its own disposable channel (Issue #178). No
//! Tool executor and no supervised-unit owner ever touches either stream.
//!
//! # Composition is cancellable owned work (Issue #145)
//!
//! External capability materialization can start an MCP process, negotiate a
//! protocol revision, and prepare the fingerprint-keyed uv environment of a
//! managed Python tool package (Issue #174). Composition therefore races the
//! attempt-derived cancellation and the control channel's EOF: the owner
//! cancels and awaits composition, then drains its retained physical owners.
//! The child never answers `Ready`, no semantic work begins, and the parent
//! settles the terminal from the child's physical outcome.
//!
//! # Message-bus invariant (child side)
//!
//! IPC never appends to the child's canonical history: the delegated task
//! becomes an ordinary durable inbound item through
//! `ConversationRuntime::submit_sourced_inbound`, and the result travels
//! back as a **candidate** frame — terminal publication authority stays
//! with the parent-side settlement owner.
//!
//! # Parent-lifetime containment (child side)
//!
//! The control channel is the liveness authority: EOF means the parent is
//! gone, and the child then drains and exits without publishing a result
//! (the parent's recovery classifies the durable ownership as
//! interrupted). A `Cancel` frame requests the ordinary attempt
//! cancellation path; the child never exits on the frame alone — it
//! settles, reports, drains, and only then exits.
//!
//! # Cancellation is runtime-owned, not observation-driven
//!
//! `ParentFrame::Cancel` commits directly into the child
//! `ConversationRuntime`'s one-shot cancellation intent through
//! `ConversationRuntime::cancel_current_or_next_attempt`: a current
//! attempt's `AgentCancellation` is requested immediately, and a
//! still-unadmitted attempt starts already-cancelled when admission
//! consumes the intent. The `AttemptAdmitted` observation is **evidence,
//! never a control dependency** — the frame is never queued behind
//! observation delivery. The existing durable model-request-start frontier
//! (M9b) alone decides whether a model request may start.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use rustx_execution_server::delegation::DelegatedWork;

#[cfg(test)]
use crate::events::types::RuntimeEvent;
use crate::message::content::TextBlock;
#[cfg(test)]
use crate::message::types::MessageBlock;
use crate::message::types::{UserContentBlock, UserSource};
use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::conversation_runtime::{InboundAdmissionError, ParentGuidanceSeal};
use crate::runtime::interaction::{
    InteractionAdmissionError, InteractionPublicationPermit, InteractionRef, InteractionRoute,
    InteractionRouteError, InteractionRouteEvent,
};
#[cfg(test)]
use crate::runtime::observation::PendingObservations;
use crate::runtime::subagent::ipc::{
    ActivityFrame, ChildFrame, ChildGuidanceOutcome, ChildGuidanceRefusal, ChildResultStatus,
    DiagnosticFrame, GuidanceResultFrame, ParentFrame, ReadyFrame, ResultFrame,
    SUBAGENT_IPC_VERSION, SubagentChildSpec, read_parent_frame, write_child_frame,
};
use crate::runtime::subagent::{
    MAX_DIAGNOSTIC_BYTES, bound_utf8, child_conversation_inspection_socket_path,
};

use super::composition::{ChildPreparation, LocalConversationCore, LocalRuntimeDependencies};
use super::dispatcher::{ChildControlDispatcher, ChildControlEvent, ChildControlHandle};
use super::live_inspection::{LiveConversationInspectionLease, LiveConversationInspectionServer};
use super::session_runtime_manager::SessionExecutionScope;

pub(crate) struct ChildInteractionRoute {
    handle: ChildControlHandle,
}

impl ChildInteractionRoute {
    pub(crate) fn new(handle: ChildControlHandle) -> Self {
        Self { handle }
    }

    fn frame(event: InteractionRouteEvent) -> ChildFrame {
        match event {
            InteractionRouteEvent::Requested(request) => ChildFrame::InteractionRequested(request),
            InteractionRouteEvent::Removed { interaction } => {
                ChildFrame::InteractionRemoved { interaction }
            }
            InteractionRouteEvent::Settled {
                interaction,
                outcome,
            } => ChildFrame::InteractionSettled {
                interaction,
                outcome,
            },
        }
    }
}

impl InteractionRoute for ChildInteractionRoute {
    fn admit_publication(
        &self,
        interaction: InteractionRef,
    ) -> BoxFuture<'static, Result<InteractionPublicationPermit, InteractionAdmissionError>> {
        self.handle.admit_interaction_publication(interaction)
    }

    fn publish(
        &self,
        event: InteractionRouteEvent,
    ) -> BoxFuture<'static, Result<(), InteractionRouteError>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .send_reliable_confirmed(Self::frame(event))
                .await
                .map_err(|_| InteractionRouteError::ControlLost)
        })
    }

    #[cfg(test)]
    fn try_publish(&self, event: InteractionRouteEvent) -> Result<(), InteractionRouteError> {
        self.handle
            .try_send_reliable(Self::frame(event))
            .map_err(|_| InteractionRouteError::ControlLost)
    }

    #[cfg(test)]
    fn try_admit_publication(
        &self,
        _interaction: InteractionRef,
    ) -> Result<InteractionPublicationPermit, InteractionAdmissionError> {
        Err(InteractionAdmissionError::ControlLost)
    }
}

/// The process entry point of the internal subagent-child mode.
///
/// Returns the process exit code: `0` for a settled run (including a
/// semantically failed or cancelled attempt — those are reported through
/// the `Result` frame, not the exit code), `2` for a startup failure
/// (already reported through `StartupError` when the channel allowed),
/// and `3` for a control-protocol violation of the parent.
pub async fn run_subagent_child() -> i32 {
    let mut control = match take_control_channel() {
        Ok(control) => control,
        Err(detail) => {
            eprintln!("subagent child: {detail}");
            return 2;
        }
    };
    let spec = match read_child_hello(&mut control).await {
        Ok(spec) => spec,
        Err(code) => return code,
    };
    let execution_scope = if let Some(grant) = spec.execution.clone() {
        match grant
            .open(&spec.session_id, &spec.workspace, &control)
            .await
        {
            Ok(scope) => Some(scope),
            Err(error) => {
                write_startup_error(&mut control, format!("Session execution handoff: {error}"))
                    .await;
                return 2;
            }
        }
    } else {
        None
    };
    let job_client = if spec.needs_parent_services() {
        match crate::runtime::subagent::ipc::jobs::Client::open(&control).await {
            Ok(client) => Some(client),
            Err(error) => {
                write_startup_error(&mut control, format!("Session Job handoff: {error}")).await;
                return 2;
            }
        }
    } else {
        None
    };
    let observation = match take_observation_channel() {
        Ok(observation) => observation,
        Err(detail) => {
            eprintln!("subagent child: observation channel: {detail}");
            return 2;
        }
    };
    let mut dispatcher = ChildControlDispatcher::start(control, observation);
    let handle = dispatcher.handle();
    if let Err(detail) = rustx_process_supervisor::nested_containment::install_authority(
        dispatcher.anchor_authority(),
    ) {
        eprintln!("subagent child: {detail}");
        return 2;
    }

    let physical_lease =
        match crate::runtime::subagent::physical_recovery::ChildPhysicalLease::acquire(&spec) {
            Ok(lease) => lease,
            Err(error) => {
                let _ = handle
                    .send_reliable(ChildFrame::StartupError(DiagnosticFrame {
                        message: format!("physical incarnation lease: {error}"),
                    }))
                    .await;
                dispatcher.shutdown().await;
                return 2;
            }
        };
    let code = match Box::pin(run_child(
        &mut dispatcher,
        &handle,
        spec,
        &physical_lease,
        execution_scope,
        job_client,
    ))
    .await
    {
        Ok(()) => 0,
        Err(ChildExit::Startup(message)) => {
            let _ = handle
                .send_reliable(ChildFrame::StartupError(DiagnosticFrame {
                    message: bound_diagnostic(message),
                }))
                .await;
            2
        }
        Err(ChildExit::Protocol(message)) => {
            eprintln!("subagent child: {message}");
            3
        }
    };
    dispatcher.shutdown().await;
    code
}

async fn write_startup_error(control: &mut tokio::net::UnixStream, message: String) {
    let _ = write_child_frame(
        control,
        &ChildFrame::StartupError(DiagnosticFrame { message }),
    )
    .await;
}

async fn read_child_hello(control: &mut tokio::net::UnixStream) -> Result<SubagentChildSpec, i32> {
    match read_parent_frame(control).await {
        Ok(Some(ParentFrame::Hello(spec))) => {
            if spec.protocol_version != SUBAGENT_IPC_VERSION {
                let _ = write_child_frame(
                    control,
                    &ChildFrame::StartupError(DiagnosticFrame {
                        message: format!(
                            "unsupported control protocol version {} (this build speaks \
                             {SUBAGENT_IPC_VERSION})",
                            spec.protocol_version
                        ),
                    }),
                )
                .await;
                return Err(2);
            }
            Ok(*spec)
        }
        Ok(Some(_)) => {
            eprintln!("subagent child: the first control frame was not Hello");
            Err(3)
        }
        Ok(None) => Err(0),
        Err(error) => {
            eprintln!("subagent child: {error}");
            Err(3)
        }
    }
}

#[derive(Debug)]
pub(crate) enum ChildExit {
    Startup(String),
    Protocol(String),
}

async fn run_child(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    spec: SubagentChildSpec,
    physical_lease: &crate::runtime::subagent::physical_recovery::ChildPhysicalLease,
    execution_scope: Option<SessionExecutionScope>,
    job_client: Option<crate::runtime::subagent::ipc::jobs::Client>,
) -> Result<(), ChildExit> {
    let delegated_work = execution_scope
        .as_ref()
        .and_then(SessionExecutionScope::delegated_work);
    let mut lifetime = ChildPhysicalLifetime::new(handle);
    lifetime.preparation.execution_scope = execution_scope;
    lifetime.preparation.job_client = job_client.clone();
    let result = Box::pin(run_child_inner(dispatcher, handle, spec, &mut lifetime)).await;
    match lifetime.settle(handle.parent_lost()).await {
        Ok(()) => {
            if delegated_work
                .as_ref()
                .is_none_or(DelegatedWork::seal_unused)
                && job_client
                    .as_ref()
                    .is_none_or(|client| !client.dispatched())
            {
                physical_lease.publish_quiescent().map_err(|error| {
                    ChildExit::Protocol(format!("publish physical settlement receipt: {error}"))
                })?;
            }
        }
        Err(failures) => {
            eprintln!(
                "subagent child: physical settlement unproven: {}",
                failures.join("; ")
            );
        }
    }
    result
}

struct ChildPhysicalLifetime {
    preparation: ChildPreparation,
    runtime: Option<crate::runtime::conversation_runtime::ConversationRuntime>,
}

impl ChildPhysicalLifetime {
    fn new(handle: &ChildControlHandle) -> Self {
        Self {
            preparation: ChildPreparation::new(CancellationSignal::new(), handle.clone()),
            runtime: None,
        }
    }

    async fn settle(self, parent_lost: bool) -> Result<(), Vec<String>> {
        match self.runtime {
            Some(runtime) => {
                runtime
                    .child_control()
                    .expect("child runtime")
                    .settle_child_physical_lifetime(parent_lost)
                    .await
            }
            None => self.preparation.settle().await,
        }
    }
}

async fn run_child_inner(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    spec: SubagentChildSpec,
    lifetime: &mut ChildPhysicalLifetime,
) -> Result<(), ChildExit> {
    if !spec.workspace.is_absolute() {
        return Err(ChildExit::Startup(
            "the child execution workspace binding is not absolute".to_owned(),
        ));
    }
    let Some(core) = Box::pin(compose_cancellably(dispatcher, handle, &spec, lifetime)).await?
    else {
        return Ok(());
    };
    let input_root = spec
        .runtime_root()
        .map_err(|error| ChildExit::Startup(error.to_string()))?;
    let workflow_output = core.workflow_terminal();
    // The child is a real live Runtime Client owner. Its host receives the
    // primary projection queue, while the bounded parent activity projector
    // receives a separate fan-out queue; both are installed before the
    // activation cut, so live non-durable state belongs to the child's own
    // projection instead of being reconstructed from SQLite or tunneled as a
    // transcript through the parent observation lane.
    let interactive = core
        .into_subagent_child_with_route(
            spec.subagent_id.clone(),
            Arc::new(ChildInteractionRoute::new(handle.clone())),
        )
        .map_err(|error| ChildExit::Startup(error.to_string()))?;
    let runtime = interactive.runtime().clone();
    let host = interactive.host().clone();
    let product = crate::runtime::local_storage::ProductRoot::existing(&spec.product_root)
        .map_err(|e| ChildExit::Startup(e.to_string()))?;
    let parent_runtime_root = product.root();
    let live_lease = match LiveConversationInspectionLease::acquire(
        &spec.product_root,
        &spec.session_id,
        &spec.child_conversation_id,
    ) {
        Ok(lease) => Some(lease),
        Err(error) => {
            let message = format!("live inspection liveness lease unavailable: {error}");
            eprintln!("subagent child: {message}");
            let _ = handle
                .send_reliable(ChildFrame::Diagnostic(DiagnosticFrame {
                    message: bound_diagnostic(message),
                }))
                .await;
            None
        }
    };
    let live_server = match LiveConversationInspectionServer::bind(
        child_conversation_inspection_socket_path(parent_runtime_root, &spec.child_conversation_id),
        host,
        spec.subagent_id.clone(),
    ) {
        Ok(server) => Some(server),
        Err(error) => {
            let message = format!("live inspection endpoint unavailable: {error}");
            eprintln!("subagent child: {message}");
            let _ = handle
                .send_reliable(ChildFrame::Diagnostic(DiagnosticFrame {
                    message: bound_diagnostic(message),
                }))
                .await;
            None
        }
    };

    let result = async {
        handle
            .send_reliable(ChildFrame::Ready(ReadyFrame {
                subagent_id: spec.subagent_id.clone(),
            }))
            .await
            .map_err(|error| ChildExit::Protocol(error.to_string()))?;
        mark_ready_sent_if_armed();
        serve_child_delegation(
            dispatcher,
            handle,
            ParentTask {
                sender: spec.parent_agent_id,
                activation: spec.subagent_id,
            },
            &input_root,
            runtime.clone(),
            workflow_output,
        )
        .await
    }
    .await;
    // A read-only inspector is a client of this process, not a reason to
    // extend the child's semantic lifetime. Once the child reports its
    // bounded result (or loses its parent), close the endpoint and remove
    // exactly its disposable socket path.
    if let Some(mut live_server) = live_server
        && let Err(error) = live_server.shutdown().await
    {
        // The already published semantic result is independent. This is
        // not proof of physical release; the parent still requires reap.
        eprintln!("subagent child: inspection cleanup: {error}");
    }
    if let Err(error) = interactive.shutdown().await {
        eprintln!("subagent child: composition cleanup: {error}");
    }
    drop(interactive);
    drop(live_lease);
    result
}

pub(crate) struct ParentTask {
    pub sender: crate::runtime::identity::AgentId,
    pub activation: crate::runtime::identity::SubagentId,
}

#[cfg(test)]
impl ParentTask {
    pub(crate) fn fixture(sender: crate::runtime::identity::AgentId) -> Self {
        Self {
            sender,
            activation: crate::runtime::identity::SubagentId::new(uuid::Uuid::new_v4().to_string()),
        }
    }
}

/// The child semantic loop after composition, activation, and the `Ready`
/// handshake: the start gate, the ordinary durable delegation inbound, the
/// terminal observation, the one bounded result candidate, and the drain.
///
/// This is the whole child-side conformance surface of Issue #138: the
/// attempt that runs here is an ordinary `ConversationRuntime` attempt with
/// the ordinary retry, deadline, tool-cancellation, publication, and
/// carryover semantics. The in-crate conformance suites drive this exact
/// function over a socket pair with a scripted model behind the same
/// runtime composition, so no child behavior is reimplemented in tests.
#[allow(clippy::too_many_lines)]
pub(crate) async fn serve_child_delegation(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    parent: ParentTask,
    input_root: &std::path::Path,
    runtime: crate::runtime::conversation_runtime::ConversationRuntime,
    workflow_output: Option<crate::runtime::workflow::WorkflowChildTerminal>,
) -> Result<(), ChildExit> {
    let delegate = loop {
        match dispatcher.next_event().await {
            Some(ChildControlEvent::Delegate(delegate)) => break delegate,
            Some(ChildControlEvent::InteractionProviderAvailable { available }) => {
                runtime.set_interaction_provider_available(available);
            }
            Some(ChildControlEvent::InteractionRespond {
                response_id,
                interaction,
                response,
            }) => {
                send_interaction_response_result(
                    handle,
                    &runtime,
                    response_id,
                    interaction,
                    response,
                )
                .await?;
            }
            Some(ChildControlEvent::Guidance { guidance_id, .. }) => {
                answer_guidance(
                    handle,
                    guidance_id,
                    ChildGuidanceOutcome::Refused(ChildGuidanceRefusal::NotDelegated),
                )
                .await?;
            }
            Some(ChildControlEvent::Cancel { .. }) | None => {
                let _ = runtime.shutdown().await;
                return Ok(());
            }
            Some(ChildControlEvent::SealGranted | ChildControlEvent::AdmissionReopened) => {
                return Err(ChildExit::Protocol("unexpected seal grant".to_owned()));
            }
            Some(ChildControlEvent::ProtocolViolation(message)) => {
                return Err(ChildExit::Protocol(message));
            }
        }
    };
    runtime.set_interaction_provider_available(delegate.interaction_provider_available);

    runtime
        .child_control()
        .expect("child runtime")
        .gate_child_turns();

    let content = delegate
        .materialize(
            input_root,
            runtime.tool_runtime().artifacts(),
            runtime
                .runtime_resources()
                .capability()
                .tool_registry()
                .model_definition_refs()
                .iter()
                .any(|tool| tool.id.as_str() == crate::tools::native::READ_TOOL_ID),
            handle.input_cancellation(),
        )
        .await;
    if handle.input_cancellation().is_cancelled() {
        let _ = runtime.shutdown().await;
        return Ok(());
    }
    let content = content.map_err(ChildExit::Protocol)?;
    let accepted = match runtime
        .child_control()
        .expect("child runtime")
        .submit_delegation(&parent.sender, &parent.activation, content)
    {
        Ok(accepted) => accepted,
        Err(error) => {
            return report_and_drain(
                handle,
                &runtime,
                ResultFrame {
                    status: ChildResultStatus::Failed,
                    content: None,
                    report: None,
                    diagnostic: Some(bound_diagnostic(format!(
                        "the delegated task was refused by the child runtime: {error}"
                    ))),
                },
            )
            .await;
        }
    };

    handle
        .send_reliable(ChildFrame::DelegateAccepted(accepted.message_id))
        .await
        .map_err(|error| ChildExit::Protocol(error.to_string()))?;
    #[cfg(test)]
    native_terminal_fixture_stage("before releasing child turn permit");
    runtime
        .child_control()
        .expect("child runtime")
        .release_child_turn();
    #[cfg(test)]
    native_terminal_fixture_stage("child turn permit released; entering terminal control");

    let mut cancelled = false;
    let mut observed_terminals: u64 = 0;
    let terminal = loop {
        let mut terminal = await_terminal(
            dispatcher,
            &runtime,
            handle,
            &parent,
            &mut cancelled,
            observed_terminals,
        )
        .await?;
        if cancelled && workflow_output.is_none() && !matches!(terminal, AttemptTerminal::Orphaned)
        {
            terminal = AttemptTerminal::Cancelled;
        }
        observed_terminals = observed_terminals.saturating_add(1);
        if cancelled || workflow_output.is_some() || matches!(terminal, AttemptTerminal::Orphaned) {
            break terminal;
        }
        if !close_parent_admission(dispatcher, handle, &runtime, &parent, &mut cancelled).await? {
            break AttemptTerminal::Cancelled;
        }
        if !matches!(terminal, AttemptTerminal::Completed(_)) {
            break terminal;
        }
        match runtime
            .child_control()
            .expect("child runtime")
            .seal_parent_guidance(observed_terminals)
            .await
        {
            ParentGuidanceSeal::Sealed => break terminal,
            ParentGuidanceSeal::Open => {
                handle
                    .send_reliable(ChildFrame::SealOpen)
                    .await
                    .map_err(|error| ChildExit::Protocol(error.to_string()))?;
                if !await_parent_admission_boundary(
                    dispatcher,
                    handle,
                    &runtime,
                    &parent,
                    true,
                    &mut cancelled,
                )
                .await?
                {
                    break AttemptTerminal::Cancelled;
                }
                runtime
                    .child_control()
                    .expect("child runtime")
                    .release_child_turn();
            }
            ParentGuidanceSeal::DurabilityFailed { diagnostic } => {
                break AttemptTerminal::Failed(diagnostic);
            }
        }
    };
    let failure = |status, diagnostic| ResultFrame {
        status,
        content: None,
        report: None,
        diagnostic: Some(bound_diagnostic(diagnostic)),
    };
    let frame = match terminal {
        AttemptTerminal::Completed(attempt_id) => {
            let latch = workflow_output
                .as_ref()
                .and_then(crate::runtime::workflow::WorkflowChildTerminal::latch);
            let result = match latch {
                Some(latch) => latch
                    .committed_value()
                    .and_then(|value| serde_json::to_string(&value).ok())
                    .map(|json| ResultFrame {
                        status: ChildResultStatus::Succeeded,
                        content: Some(json),
                        report: None,
                        diagnostic: None,
                    }),
                None => crate::runtime::subagent::report::final_frame(
                    runtime.store().as_ref(),
                    attempt_id,
                ),
            };
            result.unwrap_or_else(|| ResultFrame {
                status: ChildResultStatus::Failed,
                content: None,
                report: None,
                diagnostic: Some(if latch.is_some() {
                    "the Workflow Agent completed without a valid workflow_output commit".to_owned()
                } else {
                    "the attempt completed without a final answer".to_owned()
                }),
            })
        }
        AttemptTerminal::Cancelled => ResultFrame {
            status: ChildResultStatus::Cancelled,
            content: None,
            report: None,
            diagnostic: None,
        },
        AttemptTerminal::Failed(diagnostic) => failure(ChildResultStatus::Failed, diagnostic),
        AttemptTerminal::TimedOut => failure(
            ChildResultStatus::TimedOut,
            "the child attempt exceeded its time budget".into(),
        ),
        AttemptTerminal::LimitExceeded => failure(
            ChildResultStatus::LimitExceeded,
            if workflow_output
                .as_ref()
                .is_some_and(|output| output.latch().is_some())
            {
                "The activation exhausted its model calls without committing the required workflow_output. Partial work remains in the child conversation.".into()
            } else {
                "The activation exhausted its model calls without a final report. Partial work remains in the child conversation.".into()
            },
        ),
        AttemptTerminal::Orphaned => {
            return Ok(());
        }
    };
    report_and_drain(handle, &runtime, frame).await
}

async fn close_parent_admission(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    parent: &ParentTask,
    cancelled: &mut bool,
) -> Result<bool, ChildExit> {
    handle
        .send_reliable(ChildFrame::SealRequested)
        .await
        .map_err(|error| ChildExit::Protocol(error.to_string()))?;
    await_parent_admission_boundary(dispatcher, handle, runtime, parent, false, cancelled).await
}

async fn await_parent_admission_boundary(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    parent: &ParentTask,
    reopening: bool,
    cancelled: &mut bool,
) -> Result<bool, ChildExit> {
    if *cancelled {
        return Ok(false);
    }
    loop {
        match dispatcher.next_event().await {
            Some(ChildControlEvent::SealGranted) if !reopening => return Ok(true),
            Some(ChildControlEvent::AdmissionReopened) if reopening => return Ok(true),
            Some(ChildControlEvent::SealGranted | ChildControlEvent::AdmissionReopened) => {
                return Err(ChildExit::Protocol(
                    "out-of-order admission boundary".into(),
                ));
            }
            Some(ChildControlEvent::Guidance {
                guidance_id,
                message,
                attachments,
            }) => {
                apply_parent_guidance(handle, runtime, parent, guidance_id, message, attachments)
                    .await?;
            }
            Some(ChildControlEvent::InteractionProviderAvailable { available }) => {
                runtime.set_interaction_provider_available(available);
            }
            Some(ChildControlEvent::InteractionRespond {
                response_id,
                interaction,
                response,
            }) => {
                send_interaction_response_result(
                    handle,
                    runtime,
                    response_id,
                    interaction,
                    response,
                )
                .await?;
            }
            Some(ChildControlEvent::Cancel {
                reason: Some(reason),
            }) => {
                *cancelled = true;
                let _ = runtime.cancel_current_or_next_attempt(reason);
                return Ok(false);
            }
            Some(ChildControlEvent::ProtocolViolation(message)) => {
                return Err(ChildExit::Protocol(message));
            }
            Some(ChildControlEvent::Delegate(_) | ChildControlEvent::Cancel { reason: None })
            | None => {
                return Err(ChildExit::Protocol(
                    "parent lost while closing message admission".to_owned(),
                ));
            }
        }
    }
}

/// Composes the child runtime as **cancellable owned work** (Issue #145).
///
/// External capability materialization can take materially longer than the
/// old base-only startup — an MCP process start plus protocol negotiation, a
/// fingerprint-keyed uv environment build of a managed Python tool package
/// (Issue #174). Three things therefore race here, and the composition
/// owner is cancelled and awaited when either control authority wins:
///
/// ```text
/// Cancel from the parent   the spawn attempt no longer wants this child
/// parent control EOF       the parent process is gone
/// composition completes    the child may answer Ready
/// ```
///
/// `Ok(None)` means semantic preparation was cancelled before Ready. Any
/// physical owner created while composing remains in the lifetime epilogue;
/// only its explicit drain permits a physical receipt.
async fn compose_cancellably(
    dispatcher: &mut ChildControlDispatcher,
    handle: &ChildControlHandle,
    spec: &SubagentChildSpec,
    lifetime: &mut ChildPhysicalLifetime,
) -> Result<Option<LocalConversationCore>, ChildExit> {
    let preparation = &lifetime.preparation;
    let cancellation = preparation.cancellation();
    let dependencies = LocalRuntimeDependencies::default();
    let composition =
        LocalConversationCore::compose_subagent_child(spec, &dependencies, preparation);
    let mut composition = std::pin::pin!(composition);
    let mut events_open = true;
    let mut protocol_error = None;
    let composed = loop {
        tokio::select! {
            event = dispatcher.next_event(), if events_open => {
                let violation = match event {
                    Some(ChildControlEvent::Cancel { .. }) => {
                        cancellation.cancel();
                        None
                    }
                    Some(ChildControlEvent::InteractionProviderAvailable { .. }) => None,
                    None => {
                        events_open = false;
                        cancellation.cancel();
                        None
                    }
                    Some(ChildControlEvent::ProtocolViolation(message)) => Some(message),
                    Some(_) => Some("control frame arrived before the child answered Ready".into()),
                };
                if let Some(message) = violation {
                    protocol_error = Some(message);
                    events_open = false;
                    cancellation.cancel();
                }
            },
            composed = &mut composition => break composed,
        }
    };
    if let Ok(core) = &composed {
        lifetime.runtime = Some(core.runtime().clone());
    }
    if let Some(message) = protocol_error {
        return Err(ChildExit::Protocol(message));
    }
    match composed {
        Ok(core) => {
            if cancellation.is_cancelled() || handle.parent_lost() {
                drop(core);
                Ok(None)
            } else {
                Ok(Some(core))
            }
        }
        Err(error) => {
            if cancellation.is_cancelled() || handle.parent_lost() {
                Ok(None)
            } else {
                Err(ChildExit::Startup(format!("{error:?}")))
            }
        }
    }
}

async fn report_and_drain(
    handle: &ChildControlHandle,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    frame: ResultFrame,
) -> Result<(), ChildExit> {
    handle
        .send_reliable(ChildFrame::Result(frame))
        .await
        .map_err(|error| ChildExit::Protocol(error.to_string()))?;
    let _ = runtime.shutdown().await;
    Ok(())
}

async fn apply_parent_guidance(
    handle: &ChildControlHandle,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    parent: &ParentTask,
    guidance_id: u64,
    message: String,
    attachments: Vec<crate::message::content::UploadedFileRef>,
) -> Result<(), ChildExit> {
    let outcome = match runtime
        .child_control()
        .expect("child runtime")
        .submit_parent_guidance(
            format!("guidance:{}:{guidance_id}", parent.activation),
            UserSource::Agent {
                agent_id: parent.sender.clone(),
            },
            std::iter::once(UserContentBlock::Text(TextBlock { text: message }))
                .chain(attachments.into_iter().map(UserContentBlock::UploadedFile))
                .collect(),
        ) {
        Ok(accepted) => ChildGuidanceOutcome::Accepted(accepted.message_id),
        Err(InboundAdmissionError::GuidanceSealed) => {
            ChildGuidanceOutcome::Refused(ChildGuidanceRefusal::Settled)
        }
        Err(error) => ChildGuidanceOutcome::Refused(ChildGuidanceRefusal::Refused {
            detail: bound_diagnostic(error.to_string()),
        }),
    };
    #[cfg(test)]
    if matches!(outcome, ChildGuidanceOutcome::Accepted(_))
        && GUIDANCE_ACK_LOSS.try_with(|lose| *lose).unwrap_or(false)
    {
        return Err(ChildExit::Protocol(
            "injected control loss after durable guidance acceptance".into(),
        ));
    }
    answer_guidance(handle, guidance_id, outcome).await
}

async fn answer_guidance(
    handle: &ChildControlHandle,
    guidance_id: u64,
    outcome: ChildGuidanceOutcome,
) -> Result<(), ChildExit> {
    handle
        .send_reliable(ChildFrame::GuidanceResult(GuidanceResultFrame {
            guidance_id,
            outcome,
        }))
        .await
        .map_err(|error| ChildExit::Protocol(error.to_string()))
}

async fn send_interaction_response_result(
    handle: &ChildControlHandle,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    response_id: u64,
    interaction: crate::runtime::interaction::InteractionRef,
    response: crate::runtime::interaction::InteractionControl,
) -> Result<(), ChildExit> {
    let result = runtime.control_interaction(&interaction, response).await;
    handle
        .send_reliable(ChildFrame::InteractionResponseResult(
            crate::runtime::subagent::ipc::InteractionResponseResultFrame {
                response_id,
                interaction,
                result,
            },
        ))
        .await
        .map_err(|error| ChildExit::Protocol(error.to_string()))
}

enum AttemptTerminal {
    Completed(crate::runtime::identity::AttemptId),
    Cancelled,
    TimedOut,
    LimitExceeded,
    Failed(String),
    Orphaned,
}

impl AttemptTerminal {
    fn from_native(receipt: crate::runtime::conversation_runtime::NativeAttemptSettlement) -> Self {
        use crate::runtime::conversation_runtime::NativeAttemptOutcome;
        match receipt.outcome {
            NativeAttemptOutcome::Completed => Self::Completed(receipt.attempt_id),
            NativeAttemptOutcome::Cancelled => Self::Cancelled,
            NativeAttemptOutcome::TimedOut => Self::TimedOut,
            NativeAttemptOutcome::LimitExceeded => Self::LimitExceeded,
            NativeAttemptOutcome::ModelFailed => Self::Failed(
                "the child model request failed; native diagnostics are deferred".into(),
            ),
            NativeAttemptOutcome::MissingWorkflowOutput => Self::Failed(
                "The Workflow Agent ended twice without submitting the required workflow_output."
                    .into(),
            ),
            NativeAttemptOutcome::RuntimeFailed => Self::Failed(
                "the child runtime attempt failed; native diagnostics are deferred".into(),
            ),
        }
    }
}

async fn await_terminal(
    dispatcher: &mut ChildControlDispatcher,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    handle: &ChildControlHandle,
    parent: &ParentTask,
    cancelled: &mut bool,
    observed_terminals: u64,
) -> Result<AttemptTerminal, ChildExit> {
    await_terminal_inner(
        dispatcher,
        runtime,
        handle,
        parent,
        cancelled,
        observed_terminals,
        |_| {},
    )
    .await
}

#[cfg(test)]
async fn await_terminal_with_probe(
    dispatcher: &mut ChildControlDispatcher,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    handle: &ChildControlHandle,
    cancellation_before_admission: Arc<tokio::sync::Notify>,
    cancellation_after_admission: Arc<tokio::sync::Notify>,
) -> Result<AttemptTerminal, ChildExit> {
    await_terminal_inner(
        dispatcher,
        runtime,
        handle,
        &ParentTask::fixture(crate::runtime::identity::AgentId::new("agent-parent")),
        &mut false,
        0,
        move |delivered| {
            if delivered {
                cancellation_after_admission.notify_one();
            } else {
                cancellation_before_admission.notify_one();
            }
        },
    )
    .await
}

#[allow(clippy::too_many_lines)]
async fn await_terminal_inner<F>(
    dispatcher: &mut ChildControlDispatcher,
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    handle: &ChildControlHandle,
    parent: &ParentTask,
    cancelled: &mut bool,
    observed_terminals: u64,
    on_cancellation: F,
) -> Result<AttemptTerminal, ChildExit>
where
    F: Fn(bool) + Send + Sync + 'static,
{
    #[cfg(test)]
    native_terminal_fixture_stage("await_terminal_inner entered; subscribe native activity");
    let mut activity = runtime
        .child_control()
        .expect("child runtime")
        .child_activity();
    #[cfg(test)]
    native_terminal_fixture_stage("native activity subscribed; poll control and terminal receipt");
    loop {
        tokio::select! {
            biased;
            () = handle.parent_lost_signal() => {
                // A reliable route owner marks the same parent-liveness
                // authority as the reader's EOF path. The child must not
                // report a healthy terminal or let a stale observation wake
                // it into another model turn after that boundary.
                return Ok(AttemptTerminal::Orphaned);
            }
            event = dispatcher.next_event() => {
                match event {
                    Some(ChildControlEvent::Cancel { reason }) => {
                        #[cfg(test)]
                        native_terminal_fixture_stage("Cancel frame consumed by terminal control");
                        let Some(reason) = reason else {
                            return Err(ChildExit::Protocol(
                                "a semantic cancellation arrived without a reason".to_owned(),
                            ));
                        };
                        *cancelled = true;
                        #[cfg(test)]
                        native_terminal_fixture_stage("before native cancellation owner call");
                        let delivered = runtime.cancel_current_or_next_attempt(reason).is_some();
                        #[cfg(test)]
                        native_terminal_fixture_stage("native cancellation owner returned; notify fixture");
                        #[cfg(test)]
                        let _ = CANCELLATION_OBSERVED.try_with(|signal| signal.notify_one());
                        on_cancellation(delivered);
                    }
                    Some(ChildControlEvent::Delegate(_)) => {
                        return Err(ChildExit::Protocol(
                            "a second delegation arrived during the attempt".to_owned(),
                        ));
                    }
                    Some(ChildControlEvent::Guidance {
                        guidance_id,
                        message,
                        attachments,
                    }) => {
                        apply_parent_guidance(
                            handle,
                            runtime,
                            parent,
                            guidance_id,
                            message,
                            attachments,
                        )
                        .await?;
                    }
                    Some(ChildControlEvent::InteractionProviderAvailable { available }) => {
                        runtime.set_interaction_provider_available(available);
                    }
                    Some(ChildControlEvent::InteractionRespond {
                        response_id,
                        interaction,
                        response,
                    }) => {
                        send_interaction_response_result(
                            handle,
                            runtime,
                            response_id,
                            interaction,
                            response,
                        )
                        .await?;
                    }
                    Some(ChildControlEvent::SealGranted | ChildControlEvent::AdmissionReopened) => {
                return Err(ChildExit::Protocol("unexpected seal grant".to_owned()));
            }
            Some(ChildControlEvent::ProtocolViolation(message)) => {
                        return Err(ChildExit::Protocol(message));
                    }
                    None => return Ok(AttemptTerminal::Orphaned),
                }
            }
            receipt = native_terminal_receipt(runtime, observed_terminals) => {
                return Ok(AttemptTerminal::from_native(receipt));
            }
            result = activity.changed() => {
                if result.is_ok() {
                    handle.publish_activity(ActivityFrame { observation: activity.borrow_and_update().clone() });
                }
            }
        }
    }
}

async fn native_terminal_receipt(
    runtime: &crate::runtime::conversation_runtime::ConversationRuntime,
    observed: u64,
) -> crate::runtime::conversation_runtime::NativeAttemptSettlement {
    let receipt = runtime
        .child_control()
        .expect("child runtime")
        .child_attempt_settlement(observed)
        .await;
    #[cfg(test)]
    if let Ok(gate) = NATIVE_TERMINAL_GATE.try_with(Arc::clone) {
        gate.entered.notify_one();
        let mut release = gate.release.subscribe();
        release
            .wait_for(|released| *released)
            .await
            .expect("native terminal fixture gate remains owned");
    }
    receipt
}

fn bound_diagnostic(diagnostic: String) -> String {
    bound_utf8(diagnostic, MAX_DIAGNOSTIC_BYTES)
}

#[cfg(test)]
fn mark_ready_sent_if_armed() {
    if let Some(path) = std::env::var_os(READY_MARKER_ENV) {
        std::fs::write(path, b"ready\n").expect("the Ready marker is writable");
    }
}

#[cfg(not(test))]
const fn mark_ready_sent_if_armed() {}

#[cfg(test)]
const READY_MARKER_ENV: &str = "RUSTX_ISSUE145_READY_MARKER";

/// Takes over the inherited control channel on fd 0.
///
/// # Safety shim
///
/// This is the one explicitly allowed `unsafe` shim of the subagent
/// plane (see the `unsafe_code` policy in `Cargo.toml`): fd 0 is the
/// connected, blocking `UnixStream` endpoint the parent passed as the
/// child's standard input, and this call runs exactly once before any
/// other code touches fd 0.
#[allow(unsafe_code)]
fn take_control_channel() -> std::io::Result<tokio::net::UnixStream> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: the parent passes the connected control-channel endpoint as
    // the child's fd 0 and this is the single takeover of it.
    let std_stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(0) };
    std_stream.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(std_stream)
}

/// Takes over the inherited observation channel on fd 1 (Issue #178).
///
/// fd 1 is the connected, blocking `UnixStream` endpoint the parent passed
/// as the child's standard output: the dedicated disposable transport for
/// `Activity` frames. It shares the fd-0 safety shim's contract — one
/// takeover, before anything else touches fd 1 — and nothing else in the
/// child may write to standard output: a stray write would corrupt
/// observation framing (a diagnostics-only failure), never the control
/// channel.
#[allow(unsafe_code)]
fn take_observation_channel() -> std::io::Result<tokio::net::UnixStream> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: the parent passes the connected observation-channel endpoint
    // as the child's fd 1 and this is the single takeover of it.
    let std_stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(1) };
    std_stream.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(std_stream)
}

#[cfg(test)]
tokio::task_local! {
    static CANCELLATION_OBSERVED: Arc<tokio::sync::Notify>;
    static NATIVE_TERMINAL_GATE: Arc<NativeTerminalGate>;
    pub(crate) static GUIDANCE_ACK_LOSS: bool;
}

#[cfg(test)]
fn native_terminal_fixture_stage(stage: &str) {
    let _ = NATIVE_TERMINAL_GATE.try_with(|_| eprintln!("native-terminal-control: {stage}"));
}

#[cfg(test)]
struct NativeTerminalGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::watch::Sender<bool>,
}
#[cfg(test)]
impl NativeTerminalGate {
    fn new() -> Arc<Self> {
        let (release, _) = tokio::sync::watch::channel(false);
        Arc::new(Self {
            entered: tokio::sync::Notify::new(),
            release,
        })
    }
    fn release(&self) {
        self.release.send_replace(true);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::durable::{CanonicalStore, InboxStore, JournalStore};
    use std::sync::Arc;

    use super::*;
    use crate::agent::execution::test_sync::StartBoundaryPause;
    use crate::capabilities::{CapabilityCoordinator, CapabilityCoordinatorConfig};
    use crate::context::{AgentStatusEngine, DefaultTokenEstimator};
    use crate::model::adapter::ModelAdapter;
    use crate::runtime::conversation_runtime::{
        ConversationContextConfig, ConversationRuntime, CoordinatorProbe, Gate,
        RuntimeConversationConfig,
    };
    use crate::runtime::identity::{AgentId, ConversationId};
    use crate::runtime::types::CancellationReason;
    use crate::scripted_suites::support::fake::{FakeModel, FakeStep};
    use crate::scripted_suites::support::model::scripted_session_model;
    use crate::tools::executor::ToolRegistry;
    use crate::tools::runtime::ConversationToolRuntime;

    async fn child_test_runtime(
        dir: &tempfile::TempDir,
        start_pause: Option<StartBoundaryPause>,
        admission_gate: Option<Arc<Gate>>,
        conversation_id: ConversationId,
        model: Arc<FakeModel>,
    ) -> ConversationRuntime {
        child_test_runtime_with_seal_gate(
            dir,
            start_pause,
            admission_gate,
            None,
            conversation_id,
            model,
        )
        .await
    }

    async fn child_test_runtime_with_seal_gate(
        dir: &tempfile::TempDir,
        start_pause: Option<StartBoundaryPause>,
        admission_gate: Option<Arc<Gate>>,
        parent_guidance_seal_gate: Option<Arc<Gate>>,
        conversation_id: ConversationId,
        model: Arc<FakeModel>,
    ) -> ConversationRuntime {
        child_test_runtime_full(
            dir,
            start_pause,
            admission_gate,
            parent_guidance_seal_gate,
            None,
            None,
            conversation_id,
            model,
            None,
            None,
        )
        .await
    }

    async fn child_test_runtime_with_model_pause(
        dir: &tempfile::TempDir,
        model_arbitration_pause: crate::agent::execution::test_sync::ModelArbitrationPause,
        conversation_id: ConversationId,
        model: Arc<FakeModel>,
    ) -> ConversationRuntime {
        child_test_runtime_full(
            dir,
            None,
            None,
            None,
            None,
            Some(model_arbitration_pause),
            conversation_id,
            model,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn child_test_runtime_full(
        dir: &tempfile::TempDir,
        start_pause: Option<StartBoundaryPause>,
        admission_gate: Option<Arc<Gate>>,
        parent_guidance_seal_gate: Option<Arc<Gate>>,
        workflow_output: Option<Arc<crate::runtime::workflow::WorkflowOutputLatch>>,
        model_arbitration_pause: Option<crate::agent::execution::test_sync::ModelArbitrationPause>,
        conversation_id: ConversationId,
        model: Arc<FakeModel>,
        store: Option<Arc<crate::durable::SqliteConversationStore>>,
        tools: Option<ToolRegistry>,
    ) -> ConversationRuntime {
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let mut config = crate::tools::runtime::ConversationRuntimeConfig::new(
            &workspace,
            dir.path().join("artifacts"),
        )
        .with_extensions(crate::extensions::NativeAgentExtensions::with_agent_status(
            crate::context::AgentStatusConfig::default(),
        ));
        config.durable_binding = store.map(crate::durable::ConversationStoreBinding::new);
        let tool_runtime = ConversationToolRuntime::from_config(conversation_id.clone(), config)
            .expect("tool runtime");
        let mut activation = crate::capabilities::AgentActivation::default();
        if let Some(tools) = &tools {
            activation.profile.tools =
                crate::scripted_suites::common::fixture_tool_selection(tools);
        }
        let capability = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(tools.unwrap_or_default()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: activation,
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("environments"),
        })
        .expect("capability coordinator");
        let candidate = capability.prepare_candidate().await.expect("candidate");
        capability.commit(candidate).expect("capability commit");
        let adapter: Arc<dyn ModelAdapter> = model;
        ConversationRuntime::with_probe(
            RuntimeConversationConfig {
                explicit_model: true,
                agent_id: AgentId::new("agent-child"),
                model: scripted_session_model(adapter),
                approval_mode: crate::runtime::ApprovalMode::Plan,
                model_timeout_policy: crate::model::ModelTimeoutPolicy::default(),
                tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(
                ),
                context: ConversationContextConfig {
                    status_clock: std::sync::Arc::new(crate::context::SystemClock),

                    estimator: Arc::new(DefaultTokenEstimator),
                    status_engine: Some(AgentStatusEngine::default()),
                },
                tool_runtime,
                resources: Arc::new(crate::runtime::RuntimeResourceSnapshot::new(
                    crate::runtime::RuntimeResourceRevision::new(1),
                    Vec::new(),
                    None,
                    crate::context::ContextAssembly::new(),
                    capability.current_snapshot(),
                )),
                capability,
                clock: None,
                initial_messages: Vec::new(),
                subagents: None,
                role: match &workflow_output {
                    Some(latch) => {
                        crate::runtime::conversation_runtime::ConversationRole::WorkflowAgentRun {
                            output: Some(latch.clone()
                                as Arc<dyn crate::runtime::workflow::WorkflowOutputTerminal>),
                        }
                    }
                    None => crate::runtime::conversation_runtime::ConversationRole::SubagentChild,
                },
            },
            CoordinatorProbe {
                start_boundary_pause: start_pause,
                admission_gate,
                parent_guidance_seal_gate,
                model_arbitration_pause,
                ..CoordinatorProbe::default()
            },
        )
        .expect("child runtime")
    }
    async fn send_cancel(
        runtime: &ConversationRuntime,
        before_probe: Arc<tokio::sync::Notify>,
        after_probe: Arc<tokio::sync::Notify>,
    ) -> (
        tokio::net::UnixStream,
        tokio::net::UnixStream,
        tokio::task::JoinHandle<Result<AttemptTerminal, ChildExit>>,
    ) {
        let (mut parent_end, child_end) = tokio::net::UnixStream::pair().expect("control pair");
        let (observation_parent_end, observation_child_end) =
            tokio::net::UnixStream::pair().expect("observation pair");
        crate::runtime::subagent::ipc::write_parent_frame(
            &mut parent_end,
            &ParentFrame::Cancel {
                reason: Some(CancellationReason::UserRequested),
            },
        )
        .await
        .expect("parent sends Cancel");
        let child_runtime = runtime.clone();
        let waiter = tokio::spawn(async move {
            let mut child_end = ChildControlDispatcher::start(child_end, observation_child_end);
            let handle = child_end.handle();
            await_terminal_with_probe(
                &mut child_end,
                &child_runtime,
                &handle,
                before_probe,
                after_probe,
            )
            .await
        });
        (parent_end, observation_parent_end, waiter)
    }

    async fn assert_cancelled(waiter: tokio::task::JoinHandle<Result<AttemptTerminal, ChildExit>>) {
        let terminal = tokio::time::timeout(std::time::Duration::from_secs(10), waiter)
            .await
            .expect("child cancellation liveness")
            .expect("child waiter")
            .expect("child control loop");
        assert!(matches!(terminal, AttemptTerminal::Cancelled));
    }

    fn assert_cancelled_before_request(runtime: &ConversationRuntime, model: &FakeModel) {
        assert!(
            model.requests().is_empty(),
            "no model request crossed cancellation: {:?}",
            model.requests()
        );
        assert!(
            !runtime
                .tool_runtime()
                .durable_store()
                .read_events(None, 64)
                .expect("events")
                .events
                .iter()
                .any(|event| matches!(
                    event.event,
                    RuntimeEvent::ModelRequestStarted {
                        owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
                        ..
                    }
                ))
        );
        let events = runtime
            .tool_runtime()
            .durable_store()
            .read_events(None, 64)
            .expect("events")
            .events;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    RuntimeEvent::AttemptCancelled {
                        reason: CancellationReason::UserRequested,
                        ..
                    }
                ))
                .count(),
            1,
            "pre-request cancellation keeps its typed reason in the child journal"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_before_attempt_admission_arms_the_one_shot_intent() {
        let dir = tempfile::tempdir().expect("temp root");
        let admission_gate = Arc::new(Gate::default());
        let model = Arc::new(FakeModel::new(Vec::new()));
        let conversation_id = ConversationId::new("conv_ef886774-3d40-707f-8581-4dc1d1d5ad46");
        let runtime = child_test_runtime(
            &dir,
            None,
            Some(admission_gate.clone()),
            conversation_id,
            model.clone(),
        )
        .await;
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(Arc::clone(&observations))
            .expect("observation bridge");
        runtime.activate();
        admission_gate.arm();
        runtime
            .submit_sourced_inbound(
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "delegated task".to_owned(),
                })],
            )
            .expect("Delegate enters ordinary child inbound");
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            tokio::task::spawn_blocking({
                let admission_gate = admission_gate.clone();
                move || admission_gate.wait_entered()
            }),
        )
        .await
        .expect("admission gate liveness")
        .expect("admission gate entered");

        let cancellation_before_admission = Arc::new(tokio::sync::Notify::new());
        let (_parent_end, _observation_parent_end, waiter) = send_cancel(
            &runtime,
            cancellation_before_admission.clone(),
            Arc::new(tokio::sync::Notify::new()),
        )
        .await;
        // The child consumed Cancel and committed the runtime-owned intent
        // while the admission worker was still parked: no current attempt
        // existed, so the before-admission probe fired.
        cancellation_before_admission.notified().await;
        admission_gate.release();

        assert_cancelled(waiter).await;
        assert_cancelled_before_request(&runtime, &model);
        runtime.shutdown().await.expect("child runtime drains");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_after_admission_before_request_start_wins_the_m9_frontier() {
        let dir = tempfile::tempdir().expect("temp root");
        let (pause, mut pre_start, _) = StartBoundaryPause::install(true, false);
        let model = Arc::new(FakeModel::new(Vec::new()));
        let conversation_id = ConversationId::new("conv_4e88e6f4-6f20-7093-8e67-022aac299e55");
        let runtime =
            child_test_runtime(&dir, Some(pause), None, conversation_id, model.clone()).await;
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(Arc::clone(&observations))
            .expect("observation bridge");
        runtime.activate();
        runtime
            .submit_sourced_inbound(
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "delegated task".to_owned(),
                })],
            )
            .expect("Delegate enters ordinary child inbound");
        pre_start
            .as_mut()
            .expect("pre-start control")
            .await_park(1)
            .await;

        let cancellation_after_admission = Arc::new(tokio::sync::Notify::new());
        let (_parent_end, _observation_parent_end, waiter) = send_cancel(
            &runtime,
            Arc::new(tokio::sync::Notify::new()),
            cancellation_after_admission.clone(),
        )
        .await;
        // The child consumed Cancel and the runtime cancelled the current
        // attempt directly through its AgentCancellation (a current attempt
        // exists, so the after-admission probe fires). No observation was
        // consumed to make this happen.
        cancellation_after_admission.notified().await;
        pre_start.take().expect("pre-start control").release();

        assert_cancelled(waiter).await;
        assert_cancelled_before_request(&runtime, &model);
        runtime.shutdown().await.expect("child runtime drains");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_after_request_start_cancels_the_in_flight_request() {
        let dir = tempfile::tempdir().expect("temp root");
        let model = Arc::new(FakeModel::new(vec![vec![FakeStep::ParkUntilCancelled]]));
        let conversation_id = ConversationId::new("conv_38e54f8b-1122-775c-882b-84b4d9eeea08");
        let runtime = child_test_runtime(&dir, None, None, conversation_id, model.clone()).await;
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(Arc::clone(&observations))
            .expect("observation bridge");
        runtime.activate();
        runtime
            .submit_sourced_inbound(
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "delegated task".to_owned(),
                })],
            )
            .expect("Delegate enters ordinary child inbound");
        let mut parked = model.parked();
        parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("provider parked watch");
        assert_eq!(model.requests().len(), 1, "exactly one request started");

        let cancellation_after_admission = Arc::new(tokio::sync::Notify::new());
        let (_parent_end, _observation_parent_end, waiter) = send_cancel(
            &runtime,
            Arc::new(tokio::sync::Notify::new()),
            cancellation_after_admission.clone(),
        )
        .await;
        cancellation_after_admission.notified().await;

        assert_cancelled(waiter).await;
        assert_eq!(
            model.requests().len(),
            1,
            "one request total; cancellation never starts a second model turn"
        );
        runtime.shutdown().await.expect("child runtime drains");
    }

    #[tokio::test]
    async fn both_version_31_hello_formats_are_rejected_before_runtime_composition() {
        use crate::runtime::subagent::ipc::{read_child_frame, write_frame};
        for retired_snapshot in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (spec, _) = preparation_fixture(&directory);
            let mut hello = serde_json::to_value(spec).unwrap();
            hello["protocolVersion"] = serde_json::json!(31);
            if retired_snapshot {
                hello.as_object_mut().unwrap().remove("workspace");
                hello["workspaceSnapshot"] = serde_json::json!({
                    "borrowedFrom": null,
                    "logicalWorkspace": directory.path(), "isolation": {"type":"shared"}
                });
                hello["resolved"]["workspacePolicy"] =
                    serde_json::json!({"type":"shared_workspace"});
            }
            let (mut parent, mut child) = tokio::net::UnixStream::pair().unwrap();
            write_frame(&mut parent, 1, &serde_json::to_vec(&hello).unwrap())
                .await
                .unwrap();
            let result = read_child_hello(&mut child).await;
            if retired_snapshot {
                assert!(matches!(result, Err(3)), "retired snapshot cannot decode");
            } else {
                assert!(
                    matches!(result, Err(2)),
                    "old shared-path peer cannot negotiate"
                );
                assert!(
                    matches!(read_child_frame(&mut parent).await.unwrap(), Some(ChildFrame::StartupError(error)) if error.message.contains("unsupported control protocol version 31"))
                );
            }
        }
    }

    #[tokio::test]
    async fn version_33_hello_is_rejected_before_runtime_composition() {
        use crate::runtime::subagent::ipc::{read_child_frame, write_frame};
        let directory = tempfile::tempdir().unwrap();
        let (spec, _) = preparation_fixture(&directory);
        let mut hello = serde_json::to_value(spec).unwrap();
        hello["protocolVersion"] = serde_json::json!(33);
        for field in ["capabilities", "declaredCapabilities"] {
            assert!(
                hello["resolved"]["model"]["primary"][field]
                    .as_object_mut()
                    .unwrap()
                    .remove("jsonSchemaOutput")
                    .is_some()
            );
        }
        let (mut parent, mut child) = tokio::net::UnixStream::pair().unwrap();
        write_frame(&mut parent, 1, &serde_json::to_vec(&hello).unwrap())
            .await
            .unwrap();
        assert!(matches!(read_child_hello(&mut child).await, Err(2)));
        assert!(matches!(
            read_child_frame(&mut parent).await.unwrap(),
            Some(ChildFrame::StartupError(error))
                if error.message.contains("unsupported control protocol version 33")
        ));
    }

    fn preparation_fixture(
        dir: &tempfile::TempDir,
    ) -> (
        SubagentChildSpec,
        crate::runtime::local_storage::ProductRoot,
    ) {
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let spec = SubagentChildSpec {
            session_id: crate::runtime::identity::SessionId::new(
                "ses_01900000-0000-7000-8000-000000000001",
            ),

            protocol_version: SUBAGENT_IPC_VERSION,
            product_root: dir.path().to_path_buf(),
            mcp_oauth_home: None,
            subagent_id: crate::runtime::identity::SubagentId::new(
                "conv_4e7d4d77-5e91-762d-867c-f4b0134317e8",
            ),
            child_conversation_id: ConversationId::new("conv_4e7d4d77-5e91-762d-867c-f4b0134317e8"),
            child_agent_id: AgentId::new("agent-child"),
            parent_agent_id: AgentId::new("agent-parent"),
            resolved: crate::runtime::subagent::ResolvedSubagentSpec {
                resource_sources: std::collections::BTreeSet::new(),
                environment: Vec::new(),
                generation: crate::runtime::identity::RuntimeResourceRevision::new(1),
                skill_roots: Vec::new(),

                selection: crate::runtime::agent_profile::FrozenAgentSelection::default(),
                agent: crate::runtime::subagent::SubagentName::parse("explore")
                    .expect("canonical name"),
                definition_digest: serde_json::from_value::<
                    crate::runtime::subagent::NamedAgentDefinitionDigest,
                >(serde_json::json!(
                    "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                ))
                .expect("digest"),
                instructions: "frozen child instructions".to_owned(),
                model: crate::model::frozen::test_frozen_model_spec(
                    serde_json::from_value(serde_json::json!("local/model")).expect("model ref"),
                ),
                tools: Vec::new(),
                skills: Vec::new(),
                project_instructions: Vec::new(),
                materialization:
                    crate::runtime::subagent::resolver::ResolvedSubagentMaterialization::default(),
                extensions: crate::extensions::NativeAgentExtensions::none(),
            },
            approval_mode: crate::runtime::ApprovalMode::Plan,
            model_timeout_policy: crate::model::ModelTimeoutPolicy::default(),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            execution: None,
            workspace: workspace.clone(),
            incarnation: "incarnation-test".to_owned(),
            terminal: crate::runtime::subagent::ipc::ChildTerminalMode::Normal,
        };
        let product =
            crate::runtime::local_storage::ProductRoot::create(&spec.product_root).unwrap();
        let allocation = crate::runtime::subagent::child_conversation_allocation_path(
            product.root(),
            &spec.session_id,
            &spec.child_conversation_id,
        )
        .join(&spec.incarnation);
        std::fs::create_dir_all(&allocation).unwrap();
        (spec, product)
    }

    fn child_physical_lease(
        spec: &SubagentChildSpec,
    ) -> crate::runtime::subagent::physical_recovery::ChildPhysicalLease {
        use crate::runtime::subagent::physical_recovery::{
            ChildPhysicalLease, ParentPhysicalLease,
        };
        let product =
            crate::runtime::local_storage::ProductRoot::existing(&spec.product_root).unwrap();
        let parent = ParentPhysicalLease::reserve(
            &product,
            &spec.session_id,
            &spec.child_conversation_id,
            &spec.subagent_id,
        )
        .unwrap();
        ChildPhysicalLease::acquire_from_parent(
            &parent,
            &spec.subagent_id,
            &spec.child_conversation_id,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn composed_child_rollback_drains_without_semantic_activation() {
        let dir = tempfile::tempdir().unwrap();
        let (spec, _product) = preparation_fixture(&dir);
        let (_parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
        let handle = dispatcher.handle();
        let mut lifetime = ChildPhysicalLifetime::new(&handle);
        let core = compose_cancellably(&mut dispatcher, &handle, &spec, &mut lifetime)
            .await
            .unwrap()
            .unwrap();
        let runtime = core.runtime().clone();
        drop(core);
        assert!(!runtime.is_activated());
        lifetime.settle(false).await.unwrap();
        assert_eq!(
            runtime.lifecycle_state(),
            crate::runtime::types::ConversationLifecycleState::Quiescent
        );
        assert!(!runtime.has_current_attempt());
        assert_eq!(
            runtime.durable_ledger().unwrap(),
            [] as [crate::message::types::MessageBlock; 0]
        );
        dispatcher.shutdown().await;
    }

    #[tokio::test]
    async fn composition_error_publishes_proof_through_the_physical_epilogue() {
        let dir = tempfile::tempdir().unwrap();
        let (mut spec, product) = preparation_fixture(&dir);
        spec.terminal = crate::runtime::subagent::ipc::ChildTerminalMode::WorkflowOutput {
            output_schema: Some(serde_json::json!({"type": "invalid-schema-type"})),
        };
        let activation = spec.subagent_id.clone();
        let conversation = spec.child_conversation_id.clone();
        let session = spec.session_id.clone();
        let lease = child_physical_lease(&spec);
        let (_parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
        let handle = dispatcher.handle();
        let result = run_child(&mut dispatcher, &handle, spec, &lease, None, None).await;
        assert!(
            matches!(&result, Err(ChildExit::Startup(message))
            if message.contains("output") && message.contains("schema")),
            "{result:?}"
        );
        dispatcher.shutdown().await;
        drop(lease);
        assert!(
            crate::runtime::subagent::physical_recovery::prove_after_release(
                &product,
                &session,
                &conversation,
                &activation,
            )
            .unwrap()
            .is_some()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn protocol_failure_awaits_composition_before_publishing_physical_proof() {
        let dir = tempfile::tempdir().unwrap();
        let (spec, product) = preparation_fixture(&dir);
        let gate = crate::local_runtime::composition::arm_test_preparation_drain_gate(
            &spec.runtime_root().unwrap(),
        );
        let activation = spec.subagent_id.clone();
        let conversation = spec.child_conversation_id.clone();
        let session = spec.session_id.clone();
        let (mut parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let child = tokio::spawn(async move {
            let lease = child_physical_lease(&spec);
            let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
            let handle = dispatcher.handle();
            let result = run_child(&mut dispatcher, &handle, spec, &lease, None, None).await;
            dispatcher.shutdown().await;
            (result, lease)
        });
        gate.entered().await;
        crate::runtime::subagent::ipc::write_parent_frame(
            &mut parent,
            &ParentFrame::Delegate(crate::runtime::subagent::ipc::DelegationFrame {
                attachments: Vec::new(),
                task: crate::runtime::subagent::ipc::WireText::Inline("too early".into()),
                context: None,
                interaction_provider_available: false,
            }),
        )
        .await
        .unwrap();
        // The exact composition signal proves the protocol violation has been
        // consumed; the guarded owner still cannot complete before release.
        gate.cancellation().cancelled().await;
        assert!(!child.is_finished());
        let receipt = crate::runtime::subagent::child_conversation_allocation_path(
            product.root(),
            &session,
            &conversation,
        )
        .join("physical-settlement")
        .join(activation.as_str())
        .join("physical-settlement.json");
        let evidence: serde_json::Value =
            serde_json::from_slice(&std::fs::read(receipt).unwrap()).unwrap();
        assert_eq!(
            evidence["phase"], "running",
            "cancellation cannot publish proof before the held preparation drains"
        );
        gate.release();
        let (result, lease) = child.await.unwrap();
        assert!(matches!(result, Err(ChildExit::Protocol(_))));
        drop(lease);
        assert!(
            crate::runtime::subagent::physical_recovery::prove_after_release(
                &product,
                &session,
                &conversation,
                &activation,
            )
            .unwrap()
            .is_some()
        );
    }

    /// The Issue #145 local race, deterministically in-process (the e2e
    /// module covers the cross-process ordering; see
    /// `local_runtime::preparation_e2e`): a `Cancel` event sets
    /// the one preparation cancellation signal, and only THEN the guarded
    /// external-preparation step completes. The gate is deliberately
    /// biased to let the completed step win its internal race, so the
    /// composition's own settlement checks are what must hold: the
    /// composition must never be publishable as `Ready`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn a_step_completing_after_cancellation_never_publishes_ready() {
        let dir = tempfile::tempdir().expect("temp root");
        let (spec, product) = preparation_fixture(&dir);
        let runtime_root = spec.runtime_root().unwrap();
        let gate = crate::local_runtime::composition::arm_test_preparation_gate(&runtime_root);

        let (parent, child) = tokio::net::UnixStream::pair().expect("control pair");
        let (_observation_parent, observation_child) =
            tokio::net::UnixStream::pair().expect("observation pair");
        let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
        let handle = dispatcher.handle();
        let activation = spec.subagent_id.clone();
        let conversation = spec.child_conversation_id.clone();
        let session = spec.session_id.clone();
        let mut composed = tokio::spawn(async move {
            let lease = child_physical_lease(&spec);
            let outcome = Box::pin(run_child(
                &mut dispatcher,
                &handle,
                spec,
                &lease,
                None,
                None,
            ))
            .await;
            (outcome, dispatcher, lease)
        });

        tokio::select! {
            () = gate.entered() => {},
            result = &mut composed => panic!("composition exited before preparation gate: {:?}",
                result.map(|(outcome, _, _)| outcome)),
        }

        let (mut parent_read, mut parent_write) = parent.into_split();
        crate::runtime::subagent::ipc::write_parent_frame(
            &mut parent_write,
            &ParentFrame::Cancel { reason: None },
        )
        .await
        .expect("the Cancel frame reaches the child");

        // 3. ...and the child provably consumed it: the exact cancellation
        //    signal the gated step runs under is now set.
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            gate.cancellation().cancelled(),
        )
        .await
        .expect("liveness: the child consumed the Cancel event");

        gate.release();

        let (outcome, dispatcher, lease) =
            tokio::time::timeout(std::time::Duration::from_secs(30), composed)
                .await
                .expect("liveness: the settled composition must complete")
                .expect("the composition task must not panic");
        outcome.expect("the settled composition is not a startup failure");
        assert!(
            crate::runtime::subagent::physical_recovery::prove(
                &product,
                &session,
                &conversation,
                &activation,
            )
            .unwrap()
            .is_none()
        );
        drop(lease);
        assert!(
            crate::runtime::subagent::physical_recovery::prove_after_release(
                &product,
                &session,
                &conversation,
                &activation,
            )
            .unwrap()
            .is_some()
        );
        // No child frame at all was written: not Ready, not anything. The
        // dispatcher's explicit shutdown makes the EOF deterministic.
        dispatcher.shutdown().await;
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::runtime::subagent::ipc::read_child_frame(&mut parent_read),
        )
        .await
        .expect("liveness: the wire closes with the dispatcher");
        assert_eq!(frame, Ok(None), "the settled child is silent on the wire");
    }

    fn answer(text: &str) -> Vec<FakeStep> {
        vec![
            FakeStep::Emit(crate::model::event::ModelEvent::Started),
            FakeStep::Emit(crate::model::event::ModelEvent::TextDelta {
                block_index: crate::message::types::ContentBlockIndex::new(0),
                text: text.to_owned(),
            }),
            FakeStep::Emit(crate::model::event::ModelEvent::Completed {
                finish_reason: crate::model::finish::ModelFinishReason::Stop,
                usage: None,
            }),
        ]
    }

    /// Wires one child runtime to the production `serve_child_delegation`
    /// loop over a real control socket pair, with the test holding the
    /// parent end.
    struct SealFixture {
        input_root: tempfile::TempDir,
        parent: tokio::net::UnixStream,
        serve: tokio::task::JoinHandle<Result<(), ChildExit>>,
        observations: Arc<PendingObservations>,
    }

    fn serve_child(runtime: &ConversationRuntime) -> SealFixture {
        serve_child_with_output(runtime, None)
    }

    fn serve_child_with_output(
        runtime: &ConversationRuntime,
        workflow_output: Option<Arc<crate::runtime::workflow::WorkflowOutputLatch>>,
    ) -> SealFixture {
        serve_child_with_reopen_gate(runtime, workflow_output, None)
    }

    fn serve_child_with_reopen_gate(
        runtime: &ConversationRuntime,
        workflow_output: Option<Arc<crate::runtime::workflow::WorkflowOutputLatch>>,
        reopen_gate: Option<Arc<Gate>>,
    ) -> SealFixture {
        let (parent, relay) = tokio::net::UnixStream::pair().expect("test parent pair");
        let (driver, child_end) = tokio::net::UnixStream::pair().expect("control pair");
        let (mut driver_read, driver_write) = driver.into_split();
        let driver_write = Arc::new(tokio::sync::Mutex::new(driver_write));
        let (mut relay_read, mut relay_write) = relay.into_split();
        let writer = Arc::clone(&driver_write);
        tokio::spawn(async move {
            use crate::runtime::subagent::ipc::{read_parent_frame, write_parent_frame};
            while let Ok(Some(frame)) = read_parent_frame(&mut relay_read).await {
                if write_parent_frame(&mut *writer.lock().await, &frame)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            use crate::runtime::subagent::ipc::{
                read_child_frame, write_child_frame, write_parent_frame,
            };
            while let Ok(Some(frame)) = read_child_frame(&mut driver_read).await {
                let result = if matches!(frame, ChildFrame::SealRequested) {
                    write_parent_frame(&mut *driver_write.lock().await, &ParentFrame::SealGranted)
                        .await
                } else if matches!(frame, ChildFrame::SealOpen) {
                    if let Some(gate) = &reopen_gate {
                        tokio::task::block_in_place(|| gate.enter());
                    }
                    write_parent_frame(
                        &mut *driver_write.lock().await,
                        &ParentFrame::AdmissionReopened,
                    )
                    .await
                } else {
                    write_child_frame(&mut relay_write, &frame).await
                };
                if result.is_err() {
                    break;
                }
            }
        });
        let (_observation_parent, observation_child) =
            tokio::net::UnixStream::pair().expect("observation pair");
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(Arc::clone(&observations))
            .expect("observation bridge");
        runtime
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        let input_root = tempfile::tempdir().unwrap();
        let root = input_root.path().to_owned();
        let child_runtime = runtime.clone();
        let serve = tokio::spawn(async move {
            let mut dispatcher = ChildControlDispatcher::start(child_end, observation_child);
            let handle = dispatcher.handle();
            let result = serve_child_delegation(
                &mut dispatcher,
                &handle,
                crate::local_runtime::subagent_child::ParentTask::fixture(AgentId::new(
                    "agent-parent",
                )),
                &root,
                child_runtime,
                workflow_output.map(crate::runtime::workflow::WorkflowChildTerminal::Output),
            )
            .await;
            dispatcher.shutdown().await;
            result
        });
        SealFixture {
            input_root,
            parent,
            serve,
            observations,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn t10_t18_t19_closed_observation_source_preserves_native_child_completion() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(FakeModel::new(vec![answer("native execution completed")]));
        let runtime =
            child_test_runtime(&dir, None, None, ConversationId::generate(), model.clone()).await;
        let mut fixture = serve_child(&runtime);
        fixture.observations.close();
        delegate(
            &mut fixture.parent,
            "finish through native execution ownership",
        )
        .await;
        let result = read_result(&mut fixture.parent).await;
        assert_eq!(result.status, ChildResultStatus::Succeeded);
        assert_eq!(
            result.content.as_deref(),
            Some("native execution completed")
        );
        assert_eq!(model.requests().len(), 1);
        fixture.serve.await.unwrap().unwrap();
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn delegated_artifacts_enter_the_ordinary_child_turn() {
        use crate::runtime::subagent::ipc::{DelegationFrame, WireText, write_parent_frame};
        use crate::tools::text_input::TextRef;
        use sha2::{Digest, Sha256};
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(FakeModel::new(vec![answer("accepted")]));
        let id = ConversationId::generate();
        let mut tools = ToolRegistry::new();
        let read = crate::tools::native::subagent_child_definition(
            "read",
            crate::tools::types::ToolInvocationPolicy::default(),
        )
        .unwrap();
        crate::tools::native::register_subagent_child_tools(
            &mut tools,
            &[read],
            rustx_types::tools::types::TerminalPolicy::Background,
        )
        .unwrap();
        let runtime = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            None,
            None,
            id.clone(),
            model.clone(),
            None,
            Some(tools),
        )
        .await;
        let mut fixture = serve_child(&runtime);
        let store =
            crate::tools::ArtifactStore::new(id, fixture.input_root.path().join("delegation"))
                .unwrap();
        let artifact_id = store.create_artifact().unwrap();
        let mut writer = store.open_writer(&artifact_id).unwrap();
        let body = "inspect this text\n".repeat(4096);
        writer.write_all(body.as_bytes()).unwrap();
        writer.finish().unwrap();
        let source = WireText::Reference(TextRef {
            artifact_id,
            bytes: body.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&body)),
        });
        write_parent_frame(
            &mut fixture.parent,
            &ParentFrame::Delegate(DelegationFrame {
                attachments: vec![],
                task: source.clone(),
                context: Some(source),
                interaction_provider_available: false,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent)
                .await
                .unwrap(),
            Some(ChildFrame::DelegateAccepted(_))
        ));
        assert_eq!(
            read_result(&mut fixture.parent).await.status,
            ChildResultStatus::Succeeded
        );
        let request = model.requests().pop().unwrap();
        assert!(request.messages.iter().any(|message| matches!(message,
            crate::model::input::ModelInputMessage::Canonical(crate::message::types::MessageBlock::User(user))
                if user.content.iter().filter(|block| matches!(block, crate::message::types::UserContentBlock::Text(text)
                    if text.text.contains("inspect this text") && text.text.contains("/.rustx-output/delegation/") && text.text.len() < body.len())).count() == 2
        )));
        fixture.serve.await.unwrap().unwrap();
        runtime.shutdown().await.unwrap();
    }

    async fn delegate(parent: &mut tokio::net::UnixStream, task: &str) {
        crate::runtime::subagent::ipc::write_parent_frame(
            parent,
            &ParentFrame::Delegate(crate::runtime::subagent::ipc::DelegationFrame {
                attachments: Vec::new(),
                task: crate::runtime::subagent::ipc::WireText::Inline(task.to_owned()),
                context: None,
                interaction_provider_available: false,
            }),
        )
        .await
        .expect("parent delegates");
        assert!(matches!(
            crate::runtime::subagent::ipc::read_child_frame(parent)
                .await
                .unwrap(),
            Some(ChildFrame::DelegateAccepted(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn delegation_durable_acceptance_failure_never_acknowledges_input() {
        let dir = tempfile::tempdir().unwrap();
        let id = ConversationId::generate();
        let store =
            Arc::new(crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap());
        let model = Arc::new(FakeModel::new(vec![answer("must not run")]));
        let runtime = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            None,
            None,
            id,
            model.clone(),
            Some(store.clone()),
            None,
        )
        .await;
        let mut fixture = serve_child(&runtime);
        store.arm_fail_next_accept_commit();
        crate::runtime::subagent::ipc::write_parent_frame(
            &mut fixture.parent,
            &ParentFrame::Delegate(crate::runtime::subagent::ipc::DelegationFrame {
                attachments: Vec::new(),
                task: crate::runtime::subagent::ipc::WireText::Inline(
                    "input that cannot commit".into(),
                ),
                context: None,
                interaction_provider_available: false,
            }),
        )
        .await
        .unwrap();
        let result = read_result(&mut fixture.parent).await;
        assert_eq!(result.status, ChildResultStatus::Failed);
        assert!(
            result
                .diagnostic
                .unwrap()
                .contains("delegated task was refused")
        );
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            store.load_canonical().unwrap(),
            [] as [crate::message::types::MessageBlock; 0]
        );
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_secs(20),
                crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent),
            )
            .await
            .expect("control close liveness")
            .unwrap()
            .is_none()
        );
        fixture.serve.await.unwrap().unwrap();
        assert_eq!(
            model.requests(),
            [] as [crate::model::types::ModelRequest; 0]
        );
    }

    #[test]
    fn native_handoffs_preserve_typed_timeout_limit_and_failure() {
        use crate::runtime::conversation_runtime::{NativeAttemptOutcome, NativeAttemptSettlement};
        for outcome in [
            NativeAttemptOutcome::TimedOut,
            NativeAttemptOutcome::LimitExceeded,
            NativeAttemptOutcome::RuntimeFailed,
        ] {
            let receipt = NativeAttemptSettlement {
                ordinal: 1,
                attempt_id: crate::runtime::identity::AttemptId::new("bounded-attempt"),
                outcome,
            };
            assert!(matches!(
                (outcome, AttemptTerminal::from_native(receipt)),
                (NativeAttemptOutcome::TimedOut, AttemptTerminal::TimedOut)
                    | (
                        NativeAttemptOutcome::LimitExceeded,
                        AttemptTerminal::LimitExceeded
                    )
                    | (
                        NativeAttemptOutcome::RuntimeFailed,
                        AttemptTerminal::Failed(_)
                    )
            ));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn failed_activation_preserves_admitted_guidance_for_the_next_activation() {
        use crate::model::event::ModelEvent;
        use crate::runtime::subagent::ipc::{GuidanceFrame, read_child_frame, write_parent_frame};

        for (terminal, request_count) in [
            (
                ModelEvent::Failed {
                    error: crate::model::ModelError {
                        kind: crate::model::ModelErrorKind::InvalidRequest,
                        message: "first failure is final".into(),
                        retry_disposition: crate::model::error::ModelRetryDisposition::Never,
                        retry_after_ms: None,
                        provider_code: None,
                        context_overflow: None,
                        malformed_tool_proposal: None,
                        timeout_phase: None,
                        generation: None,
                    },
                },
                1,
            ),
            (
                ModelEvent::Completed {
                    finish_reason: crate::model::finish::ModelFinishReason::Length,
                    usage: None,
                },
                2,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let id = ConversationId::generate();
            let store =
                Arc::new(crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap());
            let mut scripts = vec![
                vec![
                    FakeStep::Emit(ModelEvent::Started),
                    FakeStep::Emit(terminal)
                ];
                request_count
            ];
            scripts.push(answer("a failed activation must never consume this turn"));
            let model = Arc::new(FakeModel::new(scripts));
            let runtime = child_test_runtime_full(
                &dir,
                None,
                None,
                None,
                None,
                None,
                id.clone(),
                model.clone(),
                Some(store.clone()),
                None,
            )
            .await;
            let (mut parent, child) = tokio::net::UnixStream::pair().unwrap();
            let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
            let observations = Arc::new(PendingObservations::new());
            runtime
                .install_observation_bridge(observations.clone())
                .unwrap();
            runtime
                .child_control()
                .expect("child runtime")
                .gate_child_turns();
            runtime.activate();
            let serving_runtime = runtime.clone();
            let serve = tokio::spawn(async move {
                let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
                let handle = dispatcher.handle();
                let result = serve_child_delegation(
                    &mut dispatcher,
                    &handle,
                    crate::local_runtime::subagent_child::ParentTask::fixture(AgentId::new(
                        "agent-parent",
                    )),
                    tempfile::tempdir().unwrap().path(),
                    serving_runtime,
                    None,
                )
                .await;
                dispatcher.shutdown().await;
                result
            });
            delegate(&mut parent, "failed delegated task").await;
            assert!(matches!(
                read_child_frame(&mut parent).await.unwrap(),
                Some(ChildFrame::SealRequested)
            ));
            assert_eq!(model.requests().len(), request_count);

            for (guidance_id, message) in [
                (1, "first accepted guidance"),
                (2, "second accepted guidance"),
            ] {
                write_parent_frame(
                    &mut parent,
                    &ParentFrame::Guidance(GuidanceFrame {
                        attachments: Vec::new(),
                        guidance_id,
                        message: message.into(),
                    }),
                )
                .await
                .unwrap();
                assert!(matches!(
                    read_child_frame(&mut parent).await.unwrap(),
                    Some(ChildFrame::GuidanceResult(GuidanceResultFrame {
                        guidance_id: accepted_id,
                        outcome: ChildGuidanceOutcome::Accepted(_),
                    })) if accepted_id == guidance_id
                ));
            }
            write_parent_frame(&mut parent, &ParentFrame::SealGranted)
                .await
                .unwrap();
            let failed = read_result(&mut parent).await;
            assert_eq!(failed.status, ChildResultStatus::Failed);
            assert!(failed.content.is_none());
            assert_eq!(
                failed.diagnostic.as_deref(),
                Some("the child model request failed; native diagnostics are deferred")
            );
            assert!(matches!(
                runtime.attempt_settlement(0).await.outcome,
                crate::runtime::conversation_runtime::NativeAttemptOutcome::ModelFailed
            ));
            assert_eq!(read_child_frame(&mut parent).await.unwrap(), None);
            serve.await.unwrap().unwrap();
            assert_eq!(
                model.requests().len(),
                request_count,
                "failure cannot spend another turn"
            );
            assert_eq!(
                runtime
                    .child_control()
                    .expect("child runtime")
                    .seal_probe_calls(),
                0,
                "failed attempts never inspect a reopen seal"
            );
            let pending = store.load_pending().unwrap();
            assert_eq!(
                pending.len(),
                2,
                "accepted guidance survives physical drain"
            );
            assert_eq!(adopted_guidance(&runtime), vec!["failed delegated task"]);

            let resumed_model = Arc::new(FakeModel::new(vec![
                answer("first guidance handled"),
                answer("second guidance handled"),
                answer("later activation answer"),
            ]));
            let resumed = child_test_runtime_full(
                &dir,
                None,
                None,
                None,
                None,
                None,
                id,
                resumed_model.clone(),
                Some(store.clone()),
                None,
            )
            .await;
            let mut fixture = serve_child(&resumed);
            resumed.admit_now_for_test();
            assert!(!resumed.has_current_attempt());
            assert_eq!(
                resumed_model.requests(),
                [] as [crate::model::types::ModelRequest; 0]
            );
            assert_eq!(store.load_pending().unwrap(), pending);
            delegate(&mut fixture.parent, "later activation task").await;
            let later = read_result(&mut fixture.parent).await;
            assert_eq!(later.status, ChildResultStatus::Succeeded);
            fixture.serve.await.unwrap().unwrap();
            assert_eq!(resumed_model.requests().len(), 3);
            assert_eq!(
                adopted_guidance(&resumed),
                vec![
                    "failed delegated task",
                    "first accepted guidance",
                    "second accepted guidance",
                    "later activation task",
                ]
            );
            assert_eq!(
                store.load_pending().unwrap(),
                [] as [crate::durable::inbox::PendingInboundItem; 0]
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn cancel_before_native_terminal_consumption_never_reopens_activation() {
        use crate::runtime::subagent::ipc::{GuidanceFrame, read_child_frame, write_parent_frame};
        let dir = tempfile::tempdir().unwrap();
        let id = ConversationId::generate();
        let store =
            Arc::new(crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap());
        let model = Arc::new(FakeModel::new(vec![answer("first"), answer("forbidden")]));
        let runtime = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            None,
            None,
            id.clone(),
            model.clone(),
            Some(store.clone()),
            None,
        )
        .await;
        let committed = Arc::new(PendingObservations::new());
        let gate = NativeTerminalGate::new();
        runtime
            .install_observation_bridge(committed.clone())
            .unwrap();
        let mut original =
            crate::scripted_suites::support::native_journal::OriginalJournal::install(
                &runtime,
                &runtime.tool_runtime().durable_store(),
                &committed,
            );
        runtime
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        let (mut parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let cancelled = Arc::new(tokio::sync::Notify::new());
        let serve = tokio::spawn(NATIVE_TERMINAL_GATE.scope(
            gate.clone(),
            CANCELLATION_OBSERVED.scope(cancelled.clone(), {
                let runtime = runtime.clone();
                async move {
                    let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
                    let handle = dispatcher.handle();
                    let result = serve_child_delegation(
                        &mut dispatcher,
                        &handle,
                        crate::local_runtime::subagent_child::ParentTask::fixture(AgentId::new(
                            "agent-parent",
                        )),
                        tempfile::tempdir().unwrap().path(),
                        runtime,
                        None,
                    )
                    .await;
                    dispatcher.shutdown().await;
                    result
                }
            }),
        ));
        delegate(&mut parent, "first task").await;
        original
            .wait_for(|event| matches!(event.event, RuntimeEvent::AttemptCompleted { .. }))
            .await;
        gate.entered.notified().await;
        write_parent_frame(
            &mut parent,
            &ParentFrame::Guidance(GuidanceFrame {
                attachments: Vec::new(),
                guidance_id: 1,
                message: "pending for a later activation".into(),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            read_child_frame(&mut parent).await.unwrap(),
            Some(ChildFrame::GuidanceResult(GuidanceResultFrame {
                outcome: ChildGuidanceOutcome::Accepted(_),
                ..
            }))
        ));
        let pending = store.load_pending().unwrap();
        assert_eq!(pending.len(), 1);
        write_parent_frame(
            &mut parent,
            &ParentFrame::Cancel {
                reason: Some(CancellationReason::UserRequested),
            },
        )
        .await
        .unwrap();
        cancelled.notified().await;
        gate.release();
        let Some(ChildFrame::Result(result)) = read_child_frame(&mut parent).await.unwrap() else {
            panic!("cancelled activation must report its result without reopening negotiation");
        };
        assert_eq!(result.status, ChildResultStatus::Cancelled);
        assert_eq!(read_child_frame(&mut parent).await.unwrap(), None);
        serve.await.unwrap().unwrap();
        assert_eq!(model.requests().len(), 1);
        assert_eq!(
            runtime
                .child_control()
                .expect("child runtime")
                .seal_probe_calls(),
            0
        );
        assert_eq!(store.load_pending().unwrap(), pending);
        let next_model = Arc::new(FakeModel::new(vec![
            answer("pending guidance handled"),
            answer("explicit continuation"),
        ]));
        let resumed = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            None,
            None,
            id,
            next_model.clone(),
            Some(store.clone()),
            None,
        )
        .await;
        let mut next = serve_child(&resumed);
        delegate(&mut next.parent, "explicit next activation").await;
        assert_eq!(
            read_result(&mut next.parent).await.status,
            ChildResultStatus::Succeeded
        );
        next.serve.await.unwrap().unwrap();
        assert_eq!(next_model.requests().len(), 2);
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            adopted_guidance(&resumed),
            vec![
                "first task",
                "pending for a later activation",
                "explicit next activation"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn cancel_during_close_admission_is_absorbing_and_preserves_guidance() {
        use crate::runtime::subagent::ipc::{GuidanceFrame, read_child_frame, write_parent_frame};

        let dir = tempfile::tempdir().unwrap();
        let id = ConversationId::generate();
        let store =
            Arc::new(crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap());
        let model = Arc::new(FakeModel::new(vec![
            answer("first answer"),
            answer("must not run"),
        ]));
        let runtime = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            None,
            None,
            id,
            model.clone(),
            Some(store.clone()),
            None,
        )
        .await;
        let (mut parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(observations.clone())
            .unwrap();
        runtime
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        let serving_runtime = runtime.clone();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let serve = tokio::spawn(async move {
            let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
            let handle = dispatcher.handle();
            let result = serve_child_delegation(
                &mut dispatcher,
                &handle,
                crate::local_runtime::subagent_child::ParentTask::fixture(AgentId::new(
                    "agent-parent",
                )),
                tempfile::tempdir().unwrap().path(),
                serving_runtime,
                None,
            )
            .await;
            // Consume the deliberately stale frame at the transport boundary,
            // after semantic serving has returned. A completed parent write
            // alone does not prove the reader drained the socket; closing it
            // with unread bytes can reset the peer instead of producing EOF.
            assert!(matches!(
                dispatcher.next_event().await,
                Some(ChildControlEvent::SealGranted)
            ));
            let _ = shutdown_rx.await;
            dispatcher.shutdown().await;
            result
        });
        delegate(&mut parent, "first task").await;
        assert!(matches!(
            read_child_frame(&mut parent).await.unwrap(),
            Some(ChildFrame::SealRequested)
        ));
        assert_eq!(model.requests().len(), 1);
        write_parent_frame(
            &mut parent,
            &ParentFrame::Guidance(GuidanceFrame {
                attachments: Vec::new(),
                guidance_id: 17,
                message: "accepted for a later activation".into(),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            read_child_frame(&mut parent).await.unwrap(),
            Some(ChildFrame::GuidanceResult(GuidanceResultFrame {
                guidance_id: 17,
                outcome: ChildGuidanceOutcome::Accepted(_)
            }))
        ));
        write_parent_frame(
            &mut parent,
            &ParentFrame::Cancel {
                reason: Some(CancellationReason::UserRequested),
            },
        )
        .await
        .unwrap();
        write_parent_frame(&mut parent, &ParentFrame::SealGranted)
            .await
            .unwrap();
        let result = read_result(&mut parent).await;
        assert_eq!(result.status, ChildResultStatus::Cancelled);
        shutdown_tx
            .send(())
            .expect("fixture retains its dispatcher");
        assert_eq!(read_child_frame(&mut parent).await.unwrap(), None);
        serve.await.unwrap().unwrap();
        assert_eq!(model.requests().len(), 1);
        assert_eq!(
            runtime
                .child_control()
                .expect("child runtime")
                .seal_probe_calls(),
            0,
            "cancel cannot reach the reopen probe"
        );
        assert_eq!(store.load_pending().unwrap().len(), 1);
        assert_eq!(adopted_guidance(&runtime), vec!["first task"]);
    }

    async fn read_result(parent: &mut tokio::net::UnixStream) -> ResultFrame {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            crate::runtime::subagent::ipc::read_child_frame(parent),
        )
        .await
        .expect("child result liveness")
        .expect("child frame")
        .expect("a terminal frame");
        match frame {
            ChildFrame::Result(result) => result,
            other => panic!("expected the one terminal result frame, got {other:?}"),
        }
    }

    fn adopted_guidance(runtime: &ConversationRuntime) -> Vec<String> {
        runtime
            .durable_ledger()
            .expect("child ledger")
            .into_iter()
            .filter_map(|block| match block {
                MessageBlock::User(user) if matches!(user.source, UserSource::Agent { .. }) => {
                    Some(
                        user.content
                            .iter()
                            .filter_map(|content| match content {
                                UserContentBlock::Text(text) => Some(text.text.as_str()),
                                _ => None,
                            })
                            .collect::<String>(),
                    )
                }
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn guidance_accepted_before_the_seal_is_observed_before_the_terminal() {
        let dir = tempfile::tempdir().expect("temp root");
        let seal_gate = Arc::new(Gate::default());
        let model = Arc::new(FakeModel::new(vec![
            answer("first answer"),
            answer("answer after the steer"),
        ]));
        let runtime = child_test_runtime_with_seal_gate(
            &dir,
            None,
            None,
            Some(seal_gate.clone()),
            ConversationId::new("conv_cba5be45-4523-71a1-820a-ccdae9d8d33e"),
            model.clone(),
        )
        .await;
        let reopen_gate = Arc::new(Gate::default());
        reopen_gate.arm();
        let mut fixture = serve_child_with_reopen_gate(&runtime, None, Some(reopen_gate.clone()));

        seal_gate.arm();
        delegate(&mut fixture.parent, "delegated task").await;

        tokio::task::spawn_blocking({
            let seal_gate = Arc::clone(&seal_gate);
            move || seal_gate.wait_entered()
        })
        .await
        .expect("the seal parks after the attempt terminal");
        assert_eq!(model.requests().len(), 1, "exactly one turn has run");

        runtime
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:1".into(),
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "focus on cancellation ownership".to_owned(),
                })],
            )
            .expect("guidance accepted before the seal commits");
        seal_gate.release();
        tokio::task::spawn_blocking({
            let gate = reopen_gate.clone();
            move || gate.wait_entered()
        })
        .await
        .unwrap();
        assert_eq!(
            model.requests().len(),
            1,
            "no continued model turn before parent Active acknowledgement"
        );
        reopen_gate.release();

        let result = read_result(&mut fixture.parent).await;
        assert_eq!(result.status, ChildResultStatus::Succeeded);
        assert_eq!(
            result.content.as_deref(),
            Some("answer after the steer"),
            "the reported answer is the one that could observe the guidance"
        );
        assert_eq!(
            model.requests().len(),
            2,
            "the accepted guidance received its ordinary model turn"
        );
        assert_eq!(
            adopted_guidance(&runtime),
            vec![
                "delegated task".to_owned(),
                "focus on cancellation ownership".to_owned(),
            ],
            "the guidance entered the SAME child conversation as ordinary \
             parent-authored inbound, after the delegation"
        );
        let last = model.requests().pop().expect("the second request");
        assert!(
            last.messages.iter().any(|message| matches!(
                message,
                crate::model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
                    if user.content.iter().any(|content| matches!(
                        content,
                        UserContentBlock::Text(text)
                            if text.text == "focus on cancellation ownership"
                    ))
            )),
            "the next ordinary model turn observed the guidance"
        );

        let after = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent),
        )
        .await
        .expect("wire close liveness")
        .expect("child frame");
        assert_eq!(after, None, "exactly one terminal result frame is written");
        fixture
            .serve
            .await
            .expect("serve task")
            .expect("serve loop");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn guidance_after_the_committed_seal_is_deterministically_refused() {
        let dir = tempfile::tempdir().expect("temp root");
        let seal_gate = Arc::new(Gate::default());
        let model = Arc::new(FakeModel::new(vec![answer("only answer")]));
        let runtime = child_test_runtime_with_seal_gate(
            &dir,
            None,
            None,
            Some(seal_gate.clone()),
            ConversationId::new("conv_bbd1ceff-5761-7ba2-8b72-38a9b275c058"),
            model.clone(),
        )
        .await;
        let mut fixture = serve_child(&runtime);

        seal_gate.arm();
        delegate(&mut fixture.parent, "delegated task").await;
        tokio::task::spawn_blocking({
            let seal_gate = Arc::clone(&seal_gate);
            move || seal_gate.wait_entered()
        })
        .await
        .expect("the seal parks after the attempt terminal");
        seal_gate.release();

        let result = read_result(&mut fixture.parent).await;
        assert_eq!(result.content.as_deref(), Some("only answer"));

        let refused = runtime
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:2".into(),
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "too late".to_owned(),
                })],
            )
            .expect_err("a sealed conversation refuses guidance");
        assert!(
            matches!(refused, InboundAdmissionError::GuidanceSealed),
            "the refusal names the committed seal, not a timing accident: {refused:?}"
        );
        assert_eq!(
            model.requests().len(),
            1,
            "a refused guidance never opens another model turn"
        );
        assert_eq!(
            adopted_guidance(&runtime),
            vec!["delegated task".to_owned()],
            "a refused guidance never enters the child conversation"
        );
        fixture
            .serve
            .await
            .expect("serve task")
            .expect("serve loop");
    }

    /// **The terminal seal fails closed (Issue #193 review finding #2).**
    ///
    /// A durable read failure is not a proof that the Pending Inbound Inbox
    /// is empty, so it must never be folded into "nothing pending". This
    /// test establishes exactly the window in which that folding would be
    /// observable, and proves the child refuses to seal:
    ///
    /// 1. **the steer is durably accepted** — `submit_parent_guidance`
    ///    returns `Ok` while the seal is parked before the coordinator lock;
    /// 2. **it has not been adopted** — the canonical ledger still contains
    ///    only the delegation, because no attempt has run since;
    /// 3. **the seal evaluates** — the gate is released, and the seal is the
    ///    only caller of the probe it is about to make;
    /// 4. **the durable pending read fails** — one narrow injected fault on
    ///    exactly that probe;
    /// 5. **the seal does not commit** — the child breaks out with a failed
    ///    terminal rather than a sealed one;
    /// 6. **the earlier answer is not published** — the reported frame
    ///    carries no content at all, so `first answer` never reaches the
    ///    parent as a successful terminal;
    /// 7. **the runtime is fail-closed** — the absorbing durability-failure
    ///    fact is committed, and every later inbound admission is refused
    ///    with it;
    /// 8. **exactly one terminal** — the wire closes immediately after the
    ///    single result frame.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_unverifiable_pending_inbox_fails_the_terminal_seal_closed() {
        let dir = tempfile::tempdir().expect("temp root");
        let seal_gate = Arc::new(Gate::default());
        let admission_gate = Arc::new(Gate::default());
        let model = Arc::new(FakeModel::new(vec![answer("first answer")]));
        let runtime = child_test_runtime_with_seal_gate(
            &dir,
            None,
            Some(admission_gate.clone()),
            Some(seal_gate.clone()),
            ConversationId::new("conv_3891c656-015e-71df-8476-79495baeeecb"),
            model.clone(),
        )
        .await;
        let mut fixture = serve_child(&runtime);

        seal_gate.arm();
        delegate(&mut fixture.parent, "delegated task").await;
        tokio::task::spawn_blocking({
            let seal_gate = Arc::clone(&seal_gate);
            move || seal_gate.wait_entered()
        })
        .await
        .expect("the seal parks after the attempt terminal");

        admission_gate.arm();
        runtime
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:3".into(),
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "unadopted guidance".to_owned(),
                })],
            )
            .expect("guidance accepted before the seal evaluates");
        tokio::task::spawn_blocking({
            let admission_gate = Arc::clone(&admission_gate);
            move || admission_gate.wait_entered()
        })
        .await
        .expect("the coordinator parks before adopting the guidance");
        assert_eq!(
            adopted_guidance(&runtime),
            vec!["delegated task".to_owned()],
            "the accepted guidance is still pending, never adopted"
        );

        runtime
            .child_control()
            .expect("child runtime")
            .arm_seal_probe_failures(1);
        seal_gate.release();

        let result = read_result(&mut fixture.parent).await;
        assert_eq!(
            result.status,
            ChildResultStatus::Failed,
            "an unverifiable pending inbox can never produce a successful terminal"
        );
        assert_eq!(
            result.content, None,
            "the answer that predates the accepted guidance is never published"
        );
        let diagnostic = result.diagnostic.clone().expect("a failure diagnostic");
        assert!(
            diagnostic.contains("could not verify the pending inbound inbox"),
            "the diagnostic names the unproven seal, not a semantic failure: {diagnostic}"
        );

        let failure = runtime
            .durability_failure()
            .expect("the absorbing durability-failure fact is committed");
        assert_eq!(
            failure.operation,
            crate::runtime::types::DurableOperation::ParentGuidanceSeal,
            "the failure is attributed to the seal's own durable operation"
        );
        assert_eq!(failure.diagnostic, diagnostic);

        admission_gate.release();

        let after = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent),
        )
        .await
        .expect("wire close liveness")
        .expect("child frame");
        assert_eq!(after, None, "exactly one terminal result frame is written");
        assert_eq!(
            model.requests().len(),
            1,
            "the failed seal never opened another model turn"
        );
        fixture
            .serve
            .await
            .expect("serve task")
            .expect("serve loop");
        assert_eq!(
            adopted_guidance(&runtime),
            vec!["delegated task".to_owned()],
            "the unverifiable guidance is never adopted after the failure"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parent_admitted_guidance_remains_durable_after_child_cancellation_intent() {
        use crate::agent::execution::test_sync::ModelArbitrationPause;

        let dir = tempfile::tempdir().expect("temp root");
        let model = Arc::new(FakeModel::new(vec![vec![
            FakeStep::Emit(crate::model::event::ModelEvent::Started),
            FakeStep::ParkUntilCancelled,
        ]]));
        let (model_pause, mut model_pause_reached, model_pause_release) =
            ModelArbitrationPause::install(1);
        let runtime = child_test_runtime_with_model_pause(
            &dir,
            model_pause,
            ConversationId::new("conv_dfe9945f-baea-7bcf-878b-65b7efa3c297"),
            model.clone(),
        )
        .await;
        let observations = Arc::new(PendingObservations::new());
        runtime
            .install_observation_bridge(Arc::clone(&observations))
            .expect("observation bridge");
        runtime.activate();
        runtime
            .submit_sourced_inbound(
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "delegated task".to_owned(),
                })],
            )
            .expect("Delegate enters ordinary child inbound");
        model_pause_reached
            .wait_for(|is_reached| *is_reached)
            .await
            .expect("model arbitration pause channel stays open");

        runtime
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:4".into(),
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "before cancellation".to_owned(),
                })],
            )
            .expect("a running, uncancelled child accepts guidance");

        runtime.cancel_current_or_next_attempt(CancellationReason::UserRequested);

        runtime
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:5".into(),
                UserSource::Agent {
                    agent_id: AgentId::new("agent-parent"),
                },
                vec![UserContentBlock::Text(TextBlock {
                    text: "after cancellation".to_owned(),
                })],
            )
            .expect("parent-admitted guidance cannot be rejected by child-local cancellation");
        let _ = model_pause_release.send(());
        runtime.shutdown().await.expect("child runtime drains");
    }

    pub(crate) async fn persistent_answer_activation(
        dir: &tempfile::TempDir,
        id: ConversationId,
        mode: &str,
    ) -> ResultFrame {
        answer_activation_at(dir, &dir.path().join("answer-child.sqlite"), id, mode).await
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn answer_activation_at(
        dir: &tempfile::TempDir,
        database: &std::path::Path,
        id: ConversationId,
        mode: &str,
    ) -> ResultFrame {
        use crate::message::types::ContentBlockIndex;
        use crate::model::event::ModelEvent;
        use crate::model::finish::ModelFinishReason;
        let store =
            Arc::new(crate::durable::SqliteConversationStore::open(id.clone(), database).unwrap());
        let refusal = vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::RefusalDelta {
                block_index: ContentBlockIndex::new(0),
                text: "Current refusal".into(),
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Refusal,
                usage: None,
            }),
        ];
        let scripts = match mode {
            "refusal" => vec![refusal],
            "narration" => {
                let mut narration = workflow_output_answer(serde_json::json!({}));
                for step in &mut narration {
                    match step {
                        FakeStep::Emit(ModelEvent::ToolCallStarted { block_index, call }) => {
                            *block_index = ContentBlockIndex::new(1);
                            call.name = "inspect".into();
                            call.tool_id = crate::runtime::identity::ToolId::new("tool-inspect");
                        }
                        FakeStep::Emit(ModelEvent::ToolCallCompleted { block_index, call }) => {
                            *block_index = ContentBlockIndex::new(1);
                            call.name = "inspect".into();
                            call.tool_id = crate::runtime::identity::ToolId::new("tool-inspect");
                        }
                        _ => {}
                    }
                }
                narration.insert(
                    1,
                    FakeStep::Emit(ModelEvent::TextDelta {
                        block_index: ContentBlockIndex::new(0),
                        text: "Earlier tool narration".into(),
                    }),
                );
                vec![narration, refusal]
            }
            "guidance" => vec![
                answer("Earlier guidance attempt"),
                answer("Concluding answer"),
            ],
            text => vec![answer(text)],
        };
        let model = Arc::new(FakeModel::new(scripts));
        let seal = (mode == "guidance").then(|| Arc::new(Gate::default()));
        let mut tools = ToolRegistry::new();
        crate::scripted_suites::support::fake::FakeTool::new(
            crate::scripted_suites::common::tool("inspect", "tool-inspect"),
            crate::scripted_suites::support::fake::success_result("inspected"),
        )
        .register(&mut tools);
        let runtime = child_test_runtime_full(
            dir,
            None,
            None,
            seal.clone(),
            None,
            None,
            id,
            model.clone(),
            Some(store.clone()),
            Some(tools),
        )
        .await;
        let restore = Arc::new(Gate::default());
        let _restore_release = restore.arm_scoped();
        if let Some(seal) = &seal {
            seal.arm();
        } else {
            runtime.install_before_restore_gate(restore.clone());
        }
        let mut fixture = serve_child(&runtime);
        delegate(&mut fixture.parent, "current task").await;
        if let Some(seal) = seal {
            tokio::task::spawn_blocking({
                let gate = seal.clone();
                move || gate.wait_entered()
            })
            .await
            .unwrap();
            runtime
                .child_control()
                .expect("child runtime")
                .submit_parent_guidance(
                    "guidance:test:6".into(),
                    UserSource::Agent {
                        agent_id: AgentId::new("agent-parent"),
                    },
                    vec![UserContentBlock::Text(TextBlock {
                        text: "accepted guidance".into(),
                    })],
                )
                .unwrap();
            seal.release();
        } else {
            tokio::task::spawn_blocking({
                let gate = restore.clone();
                move || gate.wait_entered()
            })
            .await
            .unwrap();
            assert!(
                runtime.has_current_attempt(),
                "coordinator has not restored state"
            );
            let terminal = store
                .read_events(None, 1024)
                .unwrap()
                .events
                .into_iter()
                .rev()
                .find_map(|event| match event.event {
                    RuntimeEvent::AttemptCompleted { attempt_id, .. } => Some(attempt_id),
                    _ => None,
                })
                .unwrap();
            let answer = crate::runtime::subagent::report::final_frame(store.as_ref(), terminal)
                .and_then(|frame| frame.content);
            restore.release();
            assert_eq!(
                answer.as_deref(),
                if matches!(mode, "refusal" | "narration")
                    || mode.len() > crate::runtime::subagent::REPORT_INLINE_BYTES
                {
                    None
                } else {
                    Some(mode)
                }
            );
        }
        let result = read_result(&mut fixture.parent).await;
        assert_eq!(
            crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent)
                .await
                .unwrap(),
            None
        );
        fixture.serve.await.unwrap().unwrap();
        assert_eq!(
            model.requests().len(),
            if matches!(mode, "narration" | "guidance") {
                2
            } else {
                1
            }
        );
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        result
    }

    fn workflow_output_answer(value: serde_json::Value) -> Vec<FakeStep> {
        vec![
            FakeStep::Emit(crate::model::event::ModelEvent::Started),
            FakeStep::Emit(crate::model::event::ModelEvent::ToolCallStarted {
                block_index: crate::message::types::ContentBlockIndex::new(0),
                call: crate::tools::types::ToolCallStart {
                    id: crate::runtime::identity::ToolCallId::new("call-workflow-output"),
                    tool_id: crate::runtime::identity::ToolId::new("runtime-workflow-output"),
                    name: crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME.to_owned(),
                },
            }),
            FakeStep::Emit(crate::model::event::ModelEvent::ToolCallCompleted {
                block_index: crate::message::types::ContentBlockIndex::new(0),
                call: crate::tools::types::ToolCall {
                    id: crate::runtime::identity::ToolCallId::new("call-workflow-output"),
                    tool_id: crate::runtime::identity::ToolId::new("runtime-workflow-output"),
                    name: crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME.to_owned(),
                    arguments: value,
                    arguments_error: None,
                },
            }),
            FakeStep::Emit(crate::model::event::ModelEvent::Completed {
                finish_reason: crate::model::finish::ModelFinishReason::ToolCalls,
                usage: None,
            }),
        ]
    }

    struct ReleaseNativeTerminal(Arc<NativeTerminalGate>);
    impl Drop for ReleaseNativeTerminal {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn workflow_cancellation_ordering(late: bool) -> ResultFrame {
        use crate::runtime::subagent::ipc::{read_child_frame, write_parent_frame};
        let stage = |name: &str| eprintln!("workflow-cancellation late={late}: {name}");
        stage("construct native child runtime");
        let dir = tempfile::tempdir().unwrap();
        let id = ConversationId::generate();
        let store =
            Arc::new(crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap());
        let value = serde_json::json!({"summary": "committed answer"});
        let model = Arc::new(FakeModel::new(vec![
            workflow_output_answer(value.clone()),
            answer("forbidden"),
        ]));
        let latch = Arc::new(
            crate::runtime::workflow::WorkflowOutputLatch::new(serde_json::json!({
                "type": "object", "properties": {"summary": {"type": "string"}},
                "required": ["summary"], "additionalProperties": false
            }))
            .unwrap(),
        );
        let (pause, mut before_start, _) = StartBoundaryPause::install(true, false);
        let runtime = child_test_runtime_full(
            &dir,
            if late { None } else { Some(pause) },
            None,
            None,
            Some(latch.clone()),
            None,
            id,
            model.clone(),
            Some(store.clone()),
            None,
        )
        .await;
        let committed = Arc::new(PendingObservations::new());
        let gate = NativeTerminalGate::new();
        let _release_on_unwind = ReleaseNativeTerminal(gate.clone());
        runtime
            .install_observation_bridge(committed.clone())
            .unwrap();
        let mut original =
            crate::scripted_suites::support::native_journal::OriginalJournal::install(
                &runtime,
                &runtime.tool_runtime().durable_store(),
                &committed,
            );
        runtime
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        runtime
            .child_control()
            .expect("child runtime")
            .arm_seal_probe_failures(1);
        let (mut parent, child) = tokio::net::UnixStream::pair().unwrap();
        let (_observation_parent, observation_child) = tokio::net::UnixStream::pair().unwrap();
        let cancelled = Arc::new(tokio::sync::Notify::new());
        let serve = tokio::spawn(NATIVE_TERMINAL_GATE.scope(
            gate.clone(),
            CANCELLATION_OBSERVED.scope(cancelled.clone(), {
                let runtime = runtime.clone();
                let latch = latch.clone();
                async move {
                    let mut dispatcher = ChildControlDispatcher::start(child, observation_child);
                    let handle = dispatcher.handle();
                    let result = serve_child_delegation(
                        &mut dispatcher,
                        &handle,
                        crate::local_runtime::subagent_child::ParentTask::fixture(AgentId::new(
                            "agent-parent",
                        )),
                        tempfile::tempdir().unwrap().path(),
                        runtime,
                        Some(crate::runtime::workflow::WorkflowChildTerminal::Output(
                            latch,
                        )),
                    )
                    .await;
                    dispatcher.shutdown().await;
                    result
                }
            }),
        ));
        stage("await DelegateAccepted");
        delegate(&mut parent, "produce workflow output").await;
        stage("DelegateAccepted");
        if late {
            stage("await original AttemptCompleted");
            original
                .wait_for(|event| matches!(event.event, RuntimeEvent::AttemptCompleted { .. }))
                .await;
            stage("await native terminal receipt gate");
            gate.entered.notified().await;
        } else {
            stage("await native pre-start ordinal 1");
            before_start.as_mut().unwrap().await_park(1).await;
        }
        stage("native terminal or pre-start boundary reached");
        assert_eq!(latch.committed_value(), late.then(|| value.clone()));
        assert_eq!(
            store
                .read_events(None, 256)
                .unwrap()
                .events
                .iter()
                .filter(|event| matches!(event.event, RuntimeEvent::AttemptCompleted { .. }))
                .count(),
            usize::from(late)
        );
        write_parent_frame(
            &mut parent,
            &ParentFrame::Cancel {
                reason: Some(CancellationReason::UserRequested),
            },
        )
        .await
        .unwrap();
        stage("await cancellation owner callback");
        cancelled.notified().await;
        stage("cancellation owner callback observed");
        if !late {
            before_start.take().unwrap().release();
            stage("await original AttemptCancelled");
            original
                .wait_for(|event| matches!(event.event, RuntimeEvent::AttemptCancelled { .. }))
                .await;
            stage("original AttemptCancelled observed; await native terminal receipt gate");
            gate.entered.notified().await;
        }
        stage("native terminal receipt gate reached; release");
        gate.release();
        stage("await Result");
        let Some(ChildFrame::Result(result)) = read_child_frame(&mut parent).await.unwrap() else {
            panic!("Workflow must finish at its first terminal without seal negotiation");
        };
        assert_eq!(
            result.status,
            if late {
                ChildResultStatus::Succeeded
            } else {
                ChildResultStatus::Cancelled
            }
        );
        assert_eq!(
            result.content,
            late.then(|| serde_json::to_string(&value).unwrap())
        );
        stage("Result observed; await control EOF");
        assert_eq!(read_child_frame(&mut parent).await.unwrap(), None);
        stage("control EOF observed; join serve");
        serve.await.unwrap().unwrap();
        stage("serve joined");
        assert_eq!(latch.committed_value(), late.then_some(value));
        assert_eq!(model.requests().len(), usize::from(late));
        assert_eq!(
            runtime
                .child_control()
                .expect("child runtime")
                .seal_probe_calls(),
            0
        );
        result
    }

    /// **Workflow-owned children never enter the parent-guidance terminal
    /// seal** (Issue #193 architecture review blocker 1).
    ///
    /// A Workflow `AgentRun` is structurally not steerable — the generic
    /// control plane refuses it from the ownership fact alone, before any
    /// `Guidance` frame exists — so the steering-specific seal must have no
    /// semantic effect on its lifecycle or terminal result. This test arms
    /// the seal's durable pending-inbox probe to fail **if it is invoked**
    /// and then proves, in order:
    ///
    /// 1. the Workflow child starts and commits a valid `workflow_output`;
    /// 2. the parent-guidance seal probe is never invoked — the counter is
    ///    the direct non-invocation proof, not an inference from the absence
    ///    of an observed failure (the very probe that would fail closed if
    ///    the seal were consulted);
    /// 3. the Workflow attempt completes naturally and still settles through
    ///    its ordinary successful Workflow output contract — `Succeeded`
    ///    carrying the committed value — never a `Failed` terminal derived
    ///    from a steering-only durability probe;
    /// 4. exactly one terminal frame is written;
    /// 5. no Guidance frame or steer content ever entered the child
    ///    conversation: the canonical ledger holds only the delegated task,
    ///    and exactly one model turn ran.
    ///
    /// The isolation is decided from the child's frozen terminal mode (the
    /// `workflow_output` latch), i.e. explicit ownership, never incidental
    /// timing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_workflow_owned_child_never_consults_the_parent_guidance_seal() {
        let dir = tempfile::tempdir().expect("temp root");
        let committed = serde_json::json!({ "summary": "the workflow node answer" });
        let model = Arc::new(FakeModel::new(vec![workflow_output_answer(
            committed.clone(),
        )]));
        let latch = Arc::new(
            crate::runtime::workflow::WorkflowOutputLatch::new(serde_json::json!({
                "type": "object",
                "properties": {"summary": {"type": "string"}},
                "required": ["summary"],
                "additionalProperties": false
            }))
            .expect("the frozen Workflow output schema compiles"),
        );
        let runtime = child_test_runtime_full(
            &dir,
            None,
            None,
            None,
            Some(Arc::clone(&latch)),
            None,
            ConversationId::new("conv_65454923-c390-7329-8410-7a51296c305b"),
            model.clone(),
            None,
            None,
        )
        .await;
        let mut fixture = serve_child_with_output(&runtime, Some(Arc::clone(&latch)));

        runtime
            .child_control()
            .expect("child runtime")
            .arm_seal_probe_failures(1);

        delegate(&mut fixture.parent, "produce the node output").await;

        let result = read_result(&mut fixture.parent).await;
        assert_eq!(
            result.status,
            ChildResultStatus::Succeeded,
            "a valid Workflow output completion settles Succeeded"
        );
        assert_eq!(
            result.content.as_deref(),
            Some(
                serde_json::to_string(&committed)
                    .expect("serializable")
                    .as_str()
            ),
            "the reported answer is the committed workflow_output value"
        );
        assert_eq!(
            result.diagnostic, None,
            "no steering-only durability diagnostic can touch a Workflow child"
        );
        assert_eq!(
            latch.committed_value(),
            Some(committed),
            "the latch holds the committed Workflow value"
        );

        assert_eq!(
            runtime
                .child_control()
                .expect("child runtime")
                .seal_probe_calls(),
            0,
            "a Workflow-owned child never enters the parent-guidance seal \
             protocol, so its durable probe is never consulted"
        );
        assert_eq!(
            runtime.durability_failure(),
            None,
            "no durability-failure fact was committed by any steering-only probe"
        );

        let after = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            crate::runtime::subagent::ipc::read_child_frame(&mut fixture.parent),
        )
        .await
        .expect("wire close liveness")
        .expect("child frame");
        assert_eq!(after, None, "exactly one terminal result frame is written");
        fixture
            .serve
            .await
            .expect("serve task")
            .expect("serve loop");

        assert_eq!(
            model.requests().len(),
            1,
            "the Workflow AgentRun ran exactly its own model turn"
        );
        assert_eq!(
            adopted_guidance(&runtime),
            vec!["produce the node output".to_owned()],
            "the Workflow child's conversation contains only the delegated \
             task — no Guidance frame or generic steer content ever entered it"
        );
    }
}
