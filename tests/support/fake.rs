//! Deterministic fixture model and tool executors for M3 loop tests.
//!
//! A [`FakeModel`] is a scripted `ModelAdapter`: each invocation consumes the
//! next script of [`FakeStep`]s and yields the scripted canonical events or
//! provider-derived progress,
//! optionally parking until the invocation's cancellation signal fires. A
//! [`FakeTool`] records its calls and returns one fixed normalized result,
//! optionally parking until the test releases it.
//!
//! All observation is through `tokio::sync::watch` channels, so tests can
//! deterministically wait until a scripted model emitted a known number of
//! stream items or parked, without timing races.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::unfold;
use rustx::model::{
    ModelAdapter, ModelError, ModelErrorKind, ModelEvent, ModelProtocol, ModelRequest,
    ModelStreamItem, ModelStreamProgress,
};
use rustx::runtime::CancellationSignal;
use rustx::runtime::identity::ToolCallId;
use rustx::tools::ToolProgressCapability;
use rustx::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistry,
};
use rustx::tools::types::{
    ToolCall, ToolDefinition, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub enum FakeStep {
    Emit(ModelEvent),
    Progress(ModelStreamProgress),
    ParkUntilCancelled,
    ParkUntilReleased(tokio::sync::watch::Receiver<bool>),
    Panic,
}

#[must_use]
pub fn model_release() -> (
    tokio::sync::watch::Sender<bool>,
    tokio::sync::watch::Receiver<bool>,
) {
    tokio::sync::watch::channel(false)
}

#[must_use]
pub fn fake_model(scripts: Vec<Vec<FakeStep>>) -> std::sync::Arc<FakeModel> {
    std::sync::Arc::new(FakeModel::new(scripts))
}

pub struct FakeModel {
    protocol: ModelProtocol,
    scripts: Mutex<VecDeque<Vec<FakeStep>>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    emitted: watch::Sender<u64>,
    parked: watch::Sender<bool>,
    parks: watch::Sender<u64>,
    streams_started: watch::Sender<u64>,
    streams_exited: watch::Sender<u64>,
}

struct StreamExitGuard {
    exited: watch::Sender<u64>,
}

impl Drop for StreamExitGuard {
    fn drop(&mut self) {
        self.exited.send_modify(|count| *count += 1);
    }
}

impl FakeModel {
    #[must_use]
    pub fn new(scripts: Vec<Vec<FakeStep>>) -> Self {
        Self {
            protocol: ModelProtocol::OpenAiChatCompletions,
            scripts: Mutex::new(scripts.into()),
            requests: Arc::new(Mutex::new(Vec::new())),
            emitted: watch::Sender::new(0),
            parked: watch::Sender::new(false),
            parks: watch::Sender::new(0),
            streams_started: watch::Sender::new(0),
            streams_exited: watch::Sender::new(0),
        }
    }

    #[must_use]
    pub const fn with_protocol(mut self, protocol: ModelProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    #[must_use]
    pub fn streams_exited(&self) -> watch::Receiver<u64> {
        self.streams_exited.subscribe()
    }

    #[must_use]
    pub fn streams_exited_count(&self) -> u64 {
        *self.streams_exited.borrow()
    }

    #[must_use]
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests
            .lock()
            .expect("fake model request lock")
            .clone()
    }

    #[must_use]
    pub fn emitted(&self) -> watch::Receiver<u64> {
        self.emitted.subscribe()
    }

    #[must_use]
    pub fn parked(&self) -> watch::Receiver<bool> {
        self.parked.subscribe()
    }

    #[must_use]
    pub fn parks(&self) -> watch::Receiver<u64> {
        self.parks.subscribe()
    }

    #[must_use]
    pub fn streams_started(&self) -> watch::Receiver<u64> {
        self.streams_started.subscribe()
    }

    #[must_use]
    pub fn emitted_count(&self) -> u64 {
        *self.emitted.borrow()
    }

    fn pop_script(&self) -> Vec<FakeStep> {
        self.scripts
            .lock()
            .expect("fake model script lock")
            .pop_front()
            .unwrap_or_else(|| {
                vec![FakeStep::Emit(ModelEvent::Failed {
                    error: ModelError {
                        kind: ModelErrorKind::ProviderError,
                        message: "fake model script exhausted".to_owned(),
                        retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
                        retry_after_ms: None,
                        provider_code: None,
                        context_overflow: None,
                        malformed_tool_proposal: None,
                        timeout_phase: None,
                        generation: None,
                    },
                })]
            })
    }
}

impl ModelAdapter for FakeModel {
    fn protocol(&self) -> ModelProtocol {
        self.protocol
    }

    fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationSignal,
    ) -> rustx::model::ModelStream {
        self.parked.send_replace(false);
        self.parks.send_replace(0);
        self.streams_started.send_modify(|count| *count += 1);
        self.requests
            .lock()
            .expect("fake model request lock")
            .push(request);
        let script = self.pop_script();
        let emitted = self.emitted.clone();
        let parked = self.parked.clone();
        let parks = self.parks.clone();
        let exit_guard = Arc::new(StreamExitGuard {
            exited: self.streams_exited.clone(),
        });
        Box::pin(unfold(script, move |mut script| {
            let _keep_owner_alive = &exit_guard;
            let emitted = emitted.clone();
            let parked = parked.clone();
            let parks = parks.clone();
            let cancellation = cancellation.clone();
            async move {
                loop {
                    if script.is_empty() {
                        return None;
                    }
                    let step = script.remove(0);
                    match step {
                        FakeStep::Emit(event) => {
                            emitted.send_modify(|count| *count += 1);
                            return Some((ModelStreamItem::Event(event), script));
                        }
                        FakeStep::Progress(progress) => {
                            emitted.send_modify(|count| *count += 1);
                            return Some((ModelStreamItem::Progress(progress), script));
                        }
                        FakeStep::ParkUntilCancelled => {
                            parked.send_replace(true);
                            parks.send_modify(|count| *count += 1);
                            cancellation.cancelled().await;
                            return Some((
                                ModelStreamItem::Event(ModelEvent::Failed {
                                    error: ModelError {
                                        kind: ModelErrorKind::Cancelled,
                                        message: "fake model cancelled".to_owned(),
                                        retry_disposition:
                                            rustx::model::error::ModelRetryDisposition::Never,
                                        retry_after_ms: None,
                                        provider_code: None,
                                        context_overflow: None,
                                        malformed_tool_proposal: None,
                                        timeout_phase: None,
                                        generation: None,
                                    },
                                }),
                                script,
                            ));
                        }
                        FakeStep::Panic => {
                            panic!("fake model scripted panic");
                        }
                        FakeStep::ParkUntilReleased(mut release) => {
                            parked.send_replace(true);
                            parks.send_modify(|count| *count += 1);
                            release
                                .wait_for(|released| *released)
                                .await
                                .expect("model release watch closed");
                        }
                    }
                }
            }
        }))
    }
}

pub struct FakeTool {
    definition: ToolDefinition,
    result: ToolExecutionResult,
    release: Option<watch::Sender<bool>>,
    progress_reports: usize,
    phase_gates: Vec<watch::Sender<bool>>,
    phase_reports: Vec<String>,
    calls: watch::Sender<Vec<ToolInvocation>>,
    started: watch::Sender<bool>,
    completed: watch::Sender<Vec<String>>,
}

pub async fn await_started(started: &mut watch::Receiver<bool>, description: &'static str) {
    tokio::time::timeout(
        Duration::from_secs(15),
        started.wait_for(|is_started| *is_started),
    )
    .await
    .unwrap_or_else(|_| panic!("{description}: tool start wait exceeded liveness guard"))
    .expect("fake tool start channel stays open");
}

impl FakeTool {
    #[must_use]
    pub fn new(definition: ToolDefinition, result: ToolExecutionResult) -> Self {
        Self {
            definition,
            result,
            release: None,
            progress_reports: 0,
            phase_gates: Vec::new(),
            phase_reports: Vec::new(),
            calls: watch::Sender::new(Vec::new()),
            started: watch::Sender::new(false),
            completed: watch::Sender::new(Vec::new()),
        }
    }

    #[must_use]
    pub fn parking(
        definition: ToolDefinition,
        result: ToolExecutionResult,
    ) -> (Self, watch::Sender<bool>) {
        let (release, _receiver) = watch::channel(false);
        (
            Self {
                definition,
                result,
                release: Some(release.clone()),
                progress_reports: 0,
                phase_gates: Vec::new(),
                phase_reports: Vec::new(),
                calls: watch::Sender::new(Vec::new()),
                started: watch::Sender::new(false),
                completed: watch::Sender::new(Vec::new()),
            },
            release,
        )
    }

    #[must_use]
    pub fn parking_phases(
        definition: ToolDefinition,
        result: ToolExecutionResult,
        reports: &[&str],
    ) -> (Self, Vec<watch::Sender<bool>>) {
        let gates: Vec<watch::Sender<bool>> = (0..=reports.len())
            .map(|_| watch::channel(false).0)
            .collect();
        (
            Self {
                definition,
                result,
                release: None,
                progress_reports: 0,
                phase_gates: gates.clone(),
                phase_reports: reports.iter().map(|report| (*report).to_owned()).collect(),
                calls: watch::Sender::new(Vec::new()),
                started: watch::Sender::new(false),
                completed: watch::Sender::new(Vec::new()),
            },
            gates,
        )
    }

    #[must_use]
    pub fn emitting_progress(mut self, count: usize) -> Self {
        self.progress_reports = count;
        self
    }

    #[must_use]
    pub fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    #[must_use]
    pub fn calls(&self) -> watch::Receiver<Vec<ToolInvocation>> {
        self.calls.subscribe()
    }

    #[must_use]
    pub fn started(&self) -> watch::Receiver<bool> {
        self.started.subscribe()
    }

    #[must_use]
    pub fn completed(&self) -> watch::Receiver<Vec<String>> {
        self.completed.subscribe()
    }

    pub fn register(self, registry: &mut ToolRegistry) {
        registry
            .register(self.definition.clone(), Arc::new(self))
            .expect("fake tool definitions are valid registrations");
    }
}

impl ToolExecutor for FakeTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        self.calls
            .send_modify(|calls| calls.push(invocation.clone()));
        let started = self.started.clone();
        let mut release = self.release.as_ref().map(watch::Sender::subscribe);
        let result = self.result.clone();
        let completed = self.completed.clone();
        let progress_reports = self.progress_reports;
        let phase_gates = self.phase_gates.clone();
        let phase_reports = self.phase_reports.clone();
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                started.send_replace(true);
                for index in 0..progress_reports {
                    context.progress.report(rustx::tools::types::ToolProgress {
                        message: Some(format!("progress {index}")),
                        completed: None,
                        total: None,
                    });
                }
                let outcome = 'outcome: {
                    for (index, gate) in phase_gates.iter().enumerate() {
                        let mut gate_receiver = gate.subscribe();
                        tokio::select! {
                            biased;
                            () = context.cancellation.cancelled() => {
                                break 'outcome cancelled_execution_result();
                            }
                            released = gate_receiver.wait_for(|released| *released) => {
                                released.expect("fake tool phase gate stays open");
                            }
                        }
                        if let Some(report) = phase_reports.get(index) {
                            context.progress.report(rustx::tools::types::ToolProgress {
                                message: Some(report.clone()),
                                completed: None,
                                total: None,
                            });
                        }
                    }
                    if let Some(release) = release.as_mut() {
                        tokio::select! {
                            biased;
                            () = context.cancellation.cancelled() => {
                                cancelled_execution_result()
                            }
                            released = release.wait_for(|released| *released) => {
                                released.expect("fake tool release channel stays open");
                                result
                            },
                        }
                    } else {
                        result
                    }
                };
                completed.send_modify(|order| order.push(invocation.tool_name.clone()));
                outcome
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn cancelled_execution_result() -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Cancelled {
            reason: rustx::runtime::types::CancellationReason::UserRequested,
            phase: rustx::tools::types::ToolCancellationPhase::DuringExecution,
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[must_use]
pub fn inbound_message(
    id: &str,
    text: &str,
    source: rustx::message::types::UserSource,
) -> rustx::message::types::UserMessageBlock {
    rustx::message::types::UserMessageBlock {
        id: rustx::runtime::identity::MessageId::new(id),
        content: vec![rustx::message::types::UserContentBlock::Text(
            rustx::message::content::TextBlock {
                text: text.to_owned(),
            },
        )],
        source,
        kind: rustx::message::types::InboundKind::Message,
        timestamp: Some(
            chrono::DateTime::parse_from_rfc3339("2026-08-09T12:00:00Z")
                .expect("fixed timestamp")
                .with_timezone(&chrono::Utc),
        ),
    }
}

#[derive(Debug, Clone)]
pub struct ScriptedCall {
    pub id: &'static str,
    pub tool_id: &'static str,
    pub name: &'static str,
    pub arguments: serde_json::Value,
}

#[must_use]
pub fn tool_call_events(index: u32, call: &ScriptedCall) -> Vec<ModelEvent> {
    let arguments = call.arguments.clone();
    vec![
        ModelEvent::ToolCallStarted {
            block_index: rustx::message::types::ContentBlockIndex::new(index),
            call: rustx::tools::types::ToolCallStart {
                id: ToolCallId::new(call.id),
                tool_id: rustx::runtime::identity::ToolId::new(call.tool_id),
                name: call.name.to_owned(),
            },
        },
        ModelEvent::ToolCallArgumentsDelta {
            block_index: rustx::message::types::ContentBlockIndex::new(index),
            call_id: ToolCallId::new(call.id),
            arguments_delta: serde_json::to_string(&arguments).expect("serialize arguments"),
        },
        ModelEvent::ToolCallCompleted {
            block_index: rustx::message::types::ContentBlockIndex::new(index),
            call: ToolCall {
                id: ToolCallId::new(call.id),
                tool_id: rustx::runtime::identity::ToolId::new(call.tool_id),
                name: call.name.to_owned(),
                arguments,
                arguments_error: None,
            },
        },
    ]
}

#[must_use]
pub fn success_result(text: &str) -> ToolExecutionResult {
    rustx::durable::sqlite::test_support::success_result(text)
}

#[must_use]
pub fn failed_result(error: &str) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: rustx::tools::types::ToolExecutionStatus::Failed {
            error: error.to_owned(),
        },
        content: Vec::new(),
        duration_ms: 3,
        exit_code: Some(1),
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

pub fn classification_history_messages() -> Vec<rustx::message::types::MessageBlock> {
    use rustx::message::TextBlock;
    use rustx::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, InboundKind, MessageBlock,
        ToolCallOccurrenceRef, ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    use rustx::runtime::identity::{MessageId, ToolCallId, ToolId};
    vec![
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new("classify-user"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "User data".into(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }),
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("classify-assistant"),
            content: vec![AssistantContentBlock::Text(TextBlock {
                text: "Assistant data".into(),
            })],
        }),
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("classify-proposal"),
            content: vec![AssistantContentBlock::ToolCall(rustx::tools::ToolCall {
                id: ToolCallId::new("historical-call"),
                tool_id: ToolId::new("tool"),
                name: "tool".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            })],
        }),
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("classify-tool"),
            tool_call_id: ToolCallId::new("historical-call"),
            tool_id: ToolId::new("tool"),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new("classify-proposal"),
                ContentBlockIndex::new(0),
            ),
            result: success_result("Tool data").into(),
        }),
    ]
}
