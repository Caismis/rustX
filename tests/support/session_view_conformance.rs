use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use rustx::agent::{LifecycleError, PreToolDecision, PreToolPolicy, PreToolView};
use rustx::observation::tool::ForegroundToolState;
use rustx::runtime::identity::ToolExecutionId;
use rustx::session_view::checkpoint::ViewCheckpoint;
use rustx::session_view::{ViewCursor, ViewDelivery, ViewError, ViewOutcome, ViewSnapshot};
use rustx::tools::executor::ToolRegistry;
use rustx_model::event::ModelEvent;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{ContentBlockIndex, MessageBlock, UserContentBlock};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionPolicy, ToolExecutionStatus, ToolOrigin,
};

use super::audit::assert_permission_reminder;
use super::fake::{FakeModel, FakeStep, FakeTool, ScriptedCall, await_started, success_result};
use crate::scripted_suites::common;

const LIVENESS_GUARD: Duration = Duration::from_secs(45);

pub use crate::scripted_suites::support::session_view_fixture::{
    ViewFixture as ConformanceFixture, skill_location, write_python_package, write_skill,
};

#[must_use]
pub fn text(value: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: value.to_owned(),
    })]
}

#[must_use]
pub fn one_turn_stop() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "done".to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

#[must_use]
pub fn scripted_call(
    id: &str,
    tool_id: &str,
    name: &str,
    arguments: serde_json::Value,
) -> ScriptedCall {
    ScriptedCall {
        id: Box::leak(id.to_owned().into_boxed_str()),
        tool_id: Box::leak(tool_id.to_owned().into_boxed_str()),
        name: Box::leak(name.to_owned().into_boxed_str()),
        arguments,
    }
}

#[must_use]
pub fn result<T>(response: Result<T, ViewError>) -> T {
    response.unwrap()
}
fn error<T: std::fmt::Debug>(response: Result<T, ViewError>) -> ViewError {
    response.unwrap_err()
}

pub fn subscribe(driver: &rustx::session_view::RuntimeAttachment, after_cursor: ViewCursor) {
    driver.subscribe_view(after_cursor).unwrap();
}
pub async fn submit(
    driver: &rustx::session_view::RuntimeAttachment,
    message: &str,
) -> rustx::runtime::driver::InboundAdmission {
    result(driver.submit_inbound(text(message)).await)
}

pub fn read_snapshot(
    driver: &rustx::session_view::RuntimeAttachment,
) -> (ViewSnapshot, ViewCursor) {
    let checkpoint = driver.checkpoint().unwrap();
    (checkpoint.snapshot, checkpoint.cursor)
}

pub fn transcript_page(
    driver: &rustx::session_view::RuntimeAttachment,
) -> rustx::observation::transcript::ViewTranscriptPage {
    let page = result(driver.transcript_page(None, 32));
    assert!(
        page.source_cut.is_some(),
        "the page carries its original immutable Source cut"
    );
    page
}

fn capability_field<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    driver: &rustx::session_view::RuntimeAttachment,
    cut: &rustx::observation::cut::ViewSources,
    domain: &str,
    item_offset: u64,
    field: &str,
) -> T {
    capability_value(driver, cut, domain, item_offset, &[field.to_owned()])
}

fn capability_value<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    driver: &rustx::session_view::RuntimeAttachment,
    cut: &rustx::observation::cut::ViewSources,
    domain: &str,
    item_offset: u64,
    path: &[String],
) -> T {
    use base64::Engine as _;
    let chunk = result(driver.checkpoint_value_read(cut, domain, item_offset, path, 0, 65_536));
    assert_eq!(&chunk.cut, cut);
    assert_eq!(chunk.domain, domain);
    assert_eq!(chunk.item_offset, item_offset);
    assert_eq!(chunk.path, path);
    assert_eq!(chunk.offset, 0);
    assert!(
        chunk.next_offset.is_none(),
        "this fixture's selected value fits one bounded chunk"
    );
    assert!(chunk.bytes_base64.len() <= 87_384);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&chunk.bytes_base64)
        .expect("native bounded base64");
    assert!(bytes.len() <= 65_536);
    assert_eq!(bytes.len() as u64, chunk.readable_end);
    let value = match chunk.representation {
        rustx::session_view::checkpoint::CheckpointValueRepresentation::Utf8Text => {
            serde_json::Value::String(String::from_utf8(bytes).expect("original native text"))
        }
        rustx::session_view::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1 => {
            serde_json::from_slice(&bytes).expect("original native structural field")
        }
    };
    rustx::observation::bounded::decode_domain_value(value)
        .expect("typed original capability field")
}

pub fn transcript_tool_slots(
    page: &rustx::observation::transcript::ViewTranscriptPage,
) -> Vec<rustx::observation::tool::ForegroundToolExecution> {
    let mut slots: Vec<_> = page
        .entries
        .iter()
        .flat_map(|entry| entry.tool_calls.iter().cloned())
        .collect();
    for item in &page.deferred_entries {
        let Some(value) = &item.value else {
            continue;
        };
        if value.get("tool_calls").is_none() {
            continue;
        }
        let descriptor: rustx::observation::transcript::ViewMessageDescriptor =
            rustx::observation::bounded::decode_domain_value(value.clone())
                .expect("typed finite native message descriptor");
        slots.extend(descriptor.tool_calls);
    }
    slots
}

fn is_settled(view: &ViewCheckpoint) -> bool {
    matches!(
        view.snapshot.attempt.as_ref().map(|attempt| &attempt.phase),
        Some(rustx::session_view::ViewAttemptPhase::Settled { .. })
    )
}
fn is_running(view: &ViewCheckpoint) -> bool {
    matches!(
        view.snapshot.attempt.as_ref().map(|attempt| &attempt.phase),
        Some(rustx::session_view::ViewAttemptPhase::Running)
    )
}
pub async fn receive_until(
    driver: &rustx::session_view::RuntimeAttachment,
    mut after: ViewCursor,
    mut predicate: impl FnMut(&ViewCheckpoint) -> bool,
) -> Arc<ViewCheckpoint> {
    tokio::time::timeout(LIVENESS_GUARD, async {
        loop {
            let (ViewDelivery::View { view, .. } | ViewDelivery::Delta { view, .. }) =
                driver.next_view().await
            else {
                panic!("closed view")
            };
            assert!(view.cursor > after);
            assert_eq!(
                view.read_cut.conversation_id,
                *view.snapshot.conversation_id()
            );
            if predicate(&view) {
                return view;
            }
            after = view.cursor;
        }
    })
    .await
    .expect("the observation stream must not stall")
}
async fn observe_through(
    driver: &rustx::session_view::RuntimeAttachment,
    after: ViewCursor,
    through: ViewCursor,
) {
    assert!(through >= after);
    if through > after {
        receive_until(driver, after, |view| view.cursor >= through).await;
    }
}

pub async fn await_model_parked(model: &FakeModel) {
    let mut parked = model.parked();
    tokio::time::timeout(LIVENESS_GUARD, parked.wait_for(|parked| *parked))
        .await
        .expect("the model must park")
        .expect("the model park channel stays open");
}

pub async fn submission_acceptance_is_not_settlement() {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation("accept"))
        .script(vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilReleased(release_rx),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: ".".repeat(65_536),
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ])
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);

    let accepted = submit(&driver, "hello").await;
    let rustx::runtime::driver::InboundAdmission {
        message_id,
        inbound_sequence,
    } = accepted;
    assert_eq!(
        inbound_sequence.get(),
        1,
        "the runtime assigned the sequence"
    );
    assert!(
        message_id.as_str().starts_with(&conversation("accept")),
        "the runtime owns the canonical message identity"
    );

    let observed = receive_until(&driver, cursor, is_running).await;
    assert!(!is_settled(&observed));
    let last = observed.cursor;

    release.send_replace(true);
    let rest = receive_until(&driver, last, is_settled).await;
    assert!(matches!(
        rest.snapshot.attempt.as_ref().unwrap().phase,
        rustx::session_view::ViewAttemptPhase::Settled {
            outcome: ViewOutcome::Completed { .. }
        }
    ));
    assert!(
        rest.snapshot
            .message_descriptors
            .iter()
            .any(|message| message.identity.is_some())
    );

    let (snapshot, snapshot_cursor) = read_snapshot(&driver);
    observe_through(&driver, rest.cursor, snapshot_cursor).await;
    assert_eq!(snapshot.messages.len(), 4);
    let reminder = assert_permission_reminder(&snapshot.messages);
    assert!(fixture.model.requests()[0].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
            if user.id == reminder.id)
    }));
    assert!(matches!(
        snapshot.attempt.expect("attempt").phase,
        rustx::session_view::ViewAttemptPhase::Settled { .. }
    ));
}

pub async fn inbound_batches_and_drains() {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation("batch"))
        .script(vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilReleased(release_rx),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ])
        .script(one_turn_stop())
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);

    submit(&driver, "first").await;
    let observed = receive_until(&driver, cursor, is_running).await.cursor;
    await_model_parked(&fixture.model).await;

    let rustx::runtime::driver::InboundAdmission {
        message_id: queued_id,
        inbound_sequence,
    } = submit(&driver, "second").await;
    assert_eq!(inbound_sequence.get(), 2);

    let (busy, _) = read_snapshot(&driver);
    assert_eq!(busy.inbound.pending.len(), 1);
    assert_eq!(busy.inbound.pending[0].sequence, inbound_sequence);
    assert_eq!(busy.inbound.pending[0].message.id, queued_id);

    release.send_replace(true);
    let view = receive_until(&driver, observed, is_settled).await;
    let drained = view.snapshot.inbound.last_drain.as_ref().unwrap();
    assert_eq!(drained.watermark, inbound_sequence);
    assert_eq!(drained.count, 1);
    let requests = fixture.model.requests();
    assert!(requests.iter().skip(1).any(|request| request.messages.iter().any(|message| matches!(
        message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == queued_id
    ))), "the actual adopted continuation contains the exact admitted message");

    let (settled, _) = read_snapshot(&driver);
    assert!(
        settled.inbound.pending.is_empty(),
        "the drained batch left the mailbox"
    );
    assert_eq!(
        settled
            .inbound
            .last_drain
            .expect("a drain was observed")
            .watermark,
        inbound_sequence
    );
}

pub async fn cancellation_is_acceptance_not_settlement() {
    let fixture = ConformanceFixture::builder(&conversation("cancel"))
        .script(vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilCancelled,
        ])
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);

    let response = driver.cancel_current_attempt();
    assert_eq!(error(response), ViewError::NoCurrentAttempt);

    submit(&driver, "go").await;
    let last = receive_until(&driver, cursor, is_running).await.cursor;

    let attempt_id = result(driver.cancel_current_attempt());

    let view = receive_until(&driver, last, is_settled).await;
    let attempt = view.snapshot.attempt.as_ref().unwrap();
    assert_eq!(attempt.attempt_id.as_ref(), Some(&attempt_id));
    assert!(matches!(
        attempt.phase,
        rustx::session_view::ViewAttemptPhase::Settled {
            outcome: ViewOutcome::Cancelled { .. }
        }
    ));
}

struct BeforeStartPolicy {
    entered: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Receiver<bool>,
}

impl PreToolPolicy for BeforeStartPolicy {
    fn evaluate<'a>(
        &'a self,
        _view: &'a PreToolView<'a>,
        _cancellation: &'a rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> BoxFuture<'a, Result<PreToolDecision, LifecycleError>> {
        let entered = self.entered.clone();
        let mut release = self.release.clone();
        Box::pin(async move {
            entered.send_replace(true);
            release
                .wait_for(|released| *released)
                .await
                .expect("the before-start release channel stays open");
            Ok(PreToolDecision::Allow)
        })
    }
}

pub async fn before_start_cancellation_repairs_session_view() {
    let call = scripted_call(
        "call-before-start",
        "tool-before-start",
        "before_start",
        serde_json::json!({}),
    );
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in super::fake::tool_call_events(0, &call) {
        first.push(FakeStep::Emit(event));
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));

    let tool = FakeTool::new(
        common::tool("before_start", "tool-before-start"),
        success_result("must not run"),
    );
    let calls = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let (entered, mut entered_rx) = tokio::sync::watch::channel(false);
    let (release, release_rx) = tokio::sync::watch::channel(false);
    let fixture = ConformanceFixture::builder(&conversation("before-start"))
        .script(first)
        .tools(tools)
        .build()
        .await;
    fixture
        .runtime
        .install_test_pre_tool_policy(Arc::new(BeforeStartPolicy {
            entered,
            release: release_rx,
        }));

    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);
    submit(&driver, "run then cancel").await;

    tokio::time::timeout(
        LIVENESS_GUARD,
        entered_rx.wait_for(|is_entered| *is_entered),
    )
    .await
    .expect("the real runtime must reach the pre-tool boundary")
    .expect("the pre-tool gate stays open");

    let attempt_id = result(driver.cancel_current_attempt());
    release.send_replace(true);

    let observed = receive_until(&driver, cursor, is_settled).await;
    let (snapshot, snapshot_cursor) = read_snapshot(&driver);
    observe_through(&driver, observed.cursor, snapshot_cursor).await;
    let tool_message = snapshot
        .messages
        .iter()
        .find_map(|message| match message {
            rustx_transcript::message::types::MessageBlock::Tool(tool)
                if tool.tool_call_id.as_str() == "call-before-start" =>
            {
                Some(tool)
            }
            _ => None,
        })
        .expect("the canonical ToolMessage is committed");
    assert!(matches!(
        tool_message.result.status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: ToolCancellationPhase::BeforeStart,
        }
    ));
    let attempt = snapshot.attempt.expect("attempt");
    let page = transcript_page(&driver);
    let foreground = transcript_tool_slots(&page);
    assert_eq!(foreground.len(), 1);
    assert_eq!(
        foreground[0]
            .call_id
            .as_ref()
            .expect("small fixture call ID")
            .as_str(),
        "call-before-start"
    );
    assert_eq!(observed.snapshot.messages.iter().filter(|message|matches!(message,MessageBlock::Tool(tool) if tool.tool_call_id==tool_message.tool_call_id)).count(),1);
    assert!(
        matches!(foreground[0].state, ForegroundToolState::Assembled { .. }),
        "canonical cancellation must not fabricate execution settlement"
    );
    assert_eq!(
        foreground[0].committed_result.as_ref(),
        Some(tool_message.result.as_ref())
    );

    assert_eq!(Some(&attempt_id), attempt.attempt_id.as_ref());
    assert!(calls.borrow().is_empty(), "the executor was never invoked");
}

pub async fn foreground_tool_lifecycle() {
    let call = scripted_call("call-1", "tool-alpha", "alpha", serde_json::json!({"n": 1}));
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in super::fake::tool_call_events(0, &call) {
        first.push(FakeStep::Emit(event));
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
        success_result("a"),
    )
    .register(&mut tools);
    let fixture = ConformanceFixture::builder(&conversation("tool"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);
    submit(&driver, "run the tool").await;

    let observed = receive_until(&driver, cursor, is_settled).await;
    let committed = observed
        .snapshot
        .messages
        .iter()
        .find_map(|message| {
            if let MessageBlock::Tool(tool) = message {
                Some(tool)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(committed.tool_call_id.as_str(), "call-1");
    assert_eq!(committed.tool_id.as_str(), "tool-alpha");

    let requests = fixture.model.requests();
    assert_eq!(requests.len(), 2, "the tool result continued the turn");
    assert!(
        requests[1].messages.iter().any(|message| matches!(
            message,
            rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(tool))
                if tool.tool_call_id.as_str() == "call-1"
        )),
        "the continuation carries the committed tool result"
    );

    let (snapshot, _) = read_snapshot(&driver);
    assert!(
        snapshot.attempt.expect("attempt").foreground.is_empty(),
        "the later stopping request has no foreground calls"
    );
    let page = transcript_page(&driver);
    let foreground = transcript_tool_slots(&page);
    assert_eq!(foreground.len(), 1);
    assert_eq!(
        foreground[0]
            .call_id
            .as_ref()
            .expect("bounded inline native call id fixture")
            .as_str(),
        "call-1"
    );
}

pub async fn parallel_tools_keep_independent_identities() {
    let call_a = scripted_call("call-a", "tool-alpha", "alpha", serde_json::json!({"n": 1}));
    let call_b = scripted_call("call-b", "tool-beta", "beta", serde_json::json!({"n": 2}));
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for (block, call) in [&call_a, &call_b].into_iter().enumerate() {
        let block = u32::try_from(block).expect("fits");
        for event in super::fake::tool_call_events(block, call) {
            first.push(FakeStep::Emit(event));
        }
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));

    let (tool_a, release_a) = FakeTool::parking(
        common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
        success_result("a"),
    );
    let (tool_b, release_b) = FakeTool::parking(
        common::tool_policies("beta", "tool-beta", ToolExecutionPolicy::ForegroundOnly),
        success_result("b"),
    );
    let mut started_a = tool_a.started();
    let mut started_b = tool_b.started();
    let mut completed_b = tool_b.completed();
    let mut tools = ToolRegistry::new();
    tool_a.register(&mut tools);
    tool_b.register(&mut tools);

    let fixture = ConformanceFixture::builder(&conversation("parallel"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;

    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);
    submit(&driver, "run both").await;

    let controller = tokio::spawn(async move {
        await_started(&mut started_a, "A ran").await;
        await_started(&mut started_b, "B ran").await;
        release_b.send_replace(true);
        completed_b
            .wait_for(|order| order.iter().any(|name| name == "beta"))
            .await
            .expect("B completed first");
        release_a.send_replace(true);
    });

    let observed = receive_until(&driver, cursor, is_settled).await;
    controller.await.expect("controller");

    let mut committed: Vec<_> = observed
        .snapshot
        .messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    committed.sort_unstable();
    assert_eq!(committed, ["call-a", "call-b"]);

    let (snapshot, _) = read_snapshot(&driver);
    assert!(
        snapshot.attempt.expect("attempt").foreground.is_empty(),
        "the later stopping request has no foreground calls"
    );
    let page = transcript_page(&driver);
    let foreground = transcript_tool_slots(&page);
    assert_eq!(foreground.len(), 2);
    assert_eq!(
        foreground[0]
            .call_id
            .as_ref()
            .expect("bounded inline native call id fixture")
            .as_str(),
        "call-a"
    );
    assert_eq!(
        foreground[1]
            .call_id
            .as_ref()
            .expect("bounded inline native call id fixture")
            .as_str(),
        "call-b"
    );
}

#[allow(clippy::too_many_lines)]
pub async fn background_execution_lifecycle() {
    let call = scripted_call("call-bg", "tool-bg", "bg", serde_json::json!({}));
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in super::fake::tool_call_events(0, &call) {
        first.push(FakeStep::Emit(event));
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));

    let (tool, _release) = FakeTool::parking(
        common::tool_policies("bg", "tool-bg", ToolExecutionPolicy::BackgroundOnly),
        success_result("bg"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let fixture = ConformanceFixture::builder(&conversation("background"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, cursor) = read_snapshot(&driver);
    subscribe(&driver, cursor);
    submit(&driver, "dispatch").await;

    let dispatched = receive_until(&driver, cursor, |view| !view.snapshot.jobs.is_empty()).await;
    let execution = &dispatched.snapshot.jobs[0];
    let execution_id = execution.job_id.clone();
    assert_eq!(
        execution
            .tool_id
            .as_ref()
            .expect("finite fixture identity")
            .as_str(),
        "tool-bg"
    );
    let running = |view: &ViewCheckpoint| {
        view.snapshot.jobs.iter().any(|job| {
            job.job_id == execution_id
                && job.state == rustx_transcript::tools::background::BackgroundLifecycle::Running
        })
    };
    let last = if running(&dispatched) {
        dispatched.cursor
    } else {
        receive_until(&driver, dispatched.cursor, running)
            .await
            .cursor
    };

    let page = result(driver.job_status(&execution_id.clone()));
    assert_eq!(page.items.len(), 1);
    let execution: rustx::session_view::ViewJob = rustx_observation::structural_json::decode(
        page.items[0].value.clone().expect("small job inline"),
    )
    .expect("native job");
    assert_eq!(execution.job_id, execution_id);
    let response = driver.job_status(&ToolExecutionId::new(
        "exec_52f6ba2f-c6d4-7c0a-84b7-94d48bbf97a2",
    ));
    assert_eq!(
        error(response),
        ViewError::UnknownBackgroundExecution {
            execution_id: ToolExecutionId::new("exec_52f6ba2f-c6d4-7c0a-84b7-94d48bbf97a2"),
        }
    );

    let job_id = result(driver.job_cancel(&execution_id));
    assert_eq!(job_id, execution_id);
    let rustx::session_view::types::JobOutcome { job_id, state } =
        result(driver.job_wait(&execution_id).await);
    assert_eq!(job_id, execution_id);
    assert!(state.is_terminal());

    let terminal = receive_until(&driver, last, |view| {
        view.snapshot
            .jobs
            .iter()
            .any(|job| job.job_id == execution_id && job.state.is_terminal())
    })
    .await;
    let job = terminal
        .snapshot
        .jobs
        .iter()
        .find(|job| job.job_id == execution_id)
        .unwrap();
    assert!(job.result.is_some());
}

pub async fn agent_status_is_runtime_owned() {
    let fixture = ConformanceFixture::builder(&conversation("status"))
        .script(one_turn_stop())
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (initial, cursor) = read_snapshot(&driver);
    assert!(
        initial.statuses.is_empty(),
        "no status exists before the first turn"
    );
    subscribe(&driver, cursor);
    let rustx::runtime::driver::InboundAdmission { message_id, .. } =
        submit(&driver, "hello").await;

    let view = receive_until(&driver, cursor, is_settled).await;
    let [status] = view.snapshot.statuses.as_slice() else {
        panic!("one status")
    };
    assert_eq!(status.turn, 1);
    let status_message_id = status.status_message_id.as_ref().unwrap();
    let target = status
        .opportunities
        .fresh_inbound
        .as_ref()
        .unwrap()
        .target_message_id
        .as_ref()
        .unwrap();
    assert_eq!(target, &message_id);
    assert!(status.opportunities.fresh_inbound.is_some());
    assert!(
        !status.sections.is_empty(),
        "the structured sections are projected, not only the rendering"
    );
    assert_ne!(status.rendered, "");

    assert!(
        status
            .opportunities
            .fresh_inbound
            .as_ref()
            .is_some_and(|fresh| fresh
                .target_message_id
                .as_ref()
                .is_some_and(|id| !id.as_str().is_empty())),
        "a FreshInbound composition publishes the message identity that places it"
    );
    assert!(
        status.opportunities.post_tool_batch.is_none(),
        "no settled tool batch made this composition eligible"
    );

    let (snapshot, _) = read_snapshot(&driver);
    assert_eq!(snapshot.statuses.as_slice(), std::slice::from_ref(status));
    assert!(snapshot.messages.iter().any(|message| {
        matches!(
            message,
            rustx_transcript::message::types::MessageBlock::User(user)
                if user.id == *status_message_id
        )
    }));
}

pub async fn capability_projection_is_deterministic() {
    let mut base = ToolRegistry::new();
    let description = "x".repeat(rustx::observation::bounded::CHECKPOINT_ITEM_BYTES);
    let mut list_files = common::tool_policies(
        "list_files",
        "tool-list-files",
        ToolExecutionPolicy::ForegroundOnly,
    );
    list_files.description.clone_from(&description);
    FakeTool::new(list_files, success_result("listed")).register(&mut base);

    let fixture = ConformanceFixture::builder(&conversation("capability"))
        .tools(base)
        .native_tools()
        .agent_activation(rustx::capabilities::AgentActivation {
            profile: {
                let mut profile = rustx::capabilities::AgentActivation::default().profile;
                profile.tools.mode = rustx_declarations::capabilities::selection::CodeMode::Direct;
                profile.tools.native = [(
                    "read".into(),
                    rustx_declarations::capabilities::selection::SourceExposure::Direct,
                )]
                .into();
                profile
            },
            ..rustx::capabilities::AgentActivation::default()
        })
        .workspace_fixture(|workspace| {
            write_skill(workspace, "skill-readme", "Reads the README");
        })
        .build()
        .await;
    fixture.host.projection_settled().await;
    let driver = fixture.host.attach().unwrap();
    read_snapshot(&driver);

    let page = result(driver.capability());
    assert_eq!(page.domain, "capabilities");
    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    let (captured, _) = read_snapshot(&driver);
    let capabilities = captured.capabilities;
    let revision: rustx::runtime::identity::CapabilityRevision =
        capability_field(&driver, &page.read_cut, "capabilities", 0, "revision");
    assert_eq!(revision, capabilities.revision);
    assert!(revision.get() >= 1, "an activated revision");
    let item = &page.items[0];
    assert!(!item.deferred);
    assert_eq!(item.body_complete, Some(false));
    let header: rustx::observation::capability_source::CapabilityView =
        rustx::observation::bounded::decode_domain_value(
            item.value.clone().expect("inline capability header"),
        )
        .expect("typed capability header");
    assert_eq!(&header, capabilities.as_ref());
    let tools = page
        .collections
        .iter()
        .find(|frontier| frontier.domain == "capabilities.tools")
        .expect("native tools frontier");
    assert_eq!(tools.total, 4);
    assert_eq!(tools.loaded, header.tools.len() as u64);
    assert!(tools.loaded < tools.total);
    assert_eq!(tools.next_offset, Some(0));
    assert_eq!(
        page.collections
            .iter()
            .find(|frontier| frontier.domain == "capabilities.skills")
            .expect("native Skill frontier")
            .total,
        1
    );
    let rows = result(driver.checkpoint_page(&page.read_cut, &tools.domain, 0, 1));
    assert_eq!(rows.read_cut, page.read_cut);
    assert_eq!(rows.domain, tools.domain);
    assert_eq!(rows.total, tools.total);
    assert_eq!(rows.next_offset, Some(1));
    assert_eq!(rows.items.len(), 1);
    assert_eq!(rows.items[0].offset, 0);
    assert!(rows.items[0].deferred);
    assert!(rows.items[0].value.is_none());
    let original: String =
        capability_field(&driver, &page.read_cut, &tools.domain, 0, "description");
    assert_eq!(original, description);

    let mut names = Vec::new();
    for index in 0..tools.total {
        names.push(capability_field::<String>(
            &driver,
            &page.read_cut,
            "capabilities.tools",
            index,
            "name",
        ));
    }
    assert_eq!(
        names,
        [
            "list_files",
            "read",
            "conversation_read",
            "conversation_search"
        ]
    );
    let origin: ToolOrigin =
        capability_field(&driver, &page.read_cut, "capabilities.tools", 0, "origin");
    assert_eq!(
        origin,
        ToolOrigin::Host {
            namespace: None,
            name: "list_files".into()
        }
    );
    let skill: String = capability_field(&driver, &page.read_cut, "capabilities.skills", 0, "name");
    assert_eq!(skill, "skill-readme");
    let location: String = capability_field(
        &driver,
        &page.read_cut,
        "capabilities.skills",
        0,
        "location",
    );
    assert_eq!(
        location,
        skill_location(
            fixture.runtime.tool_runtime().workspace().root(),
            "skill-readme"
        )
    );

    let again = result(driver.capability());
    assert_eq!(again, page);
    let (snapshot, _) = read_snapshot(&driver);
    assert_eq!(snapshot.capabilities, capabilities);

    let wire = serde_json::to_string(&capabilities).expect("the projection serializes");
    for forbidden in [
        "\"executor\":",
        "\"environment\":",
        "\"interpreter\":",
        "\"worker\":",
    ] {
        assert!(
            !wire.contains(forbidden),
            "the capability wire shape must not carry `{forbidden}`: {wire}"
        );
    }
}

/// Managed Python tool packages are projected with their typed package provenance.
///
/// Unlike the macro-driven scenarios this one is deliberately **not** run
/// once per driver with a fresh fixture each time: preparing the package's
/// isolated uv environment is the expensive, network-bound step, and two
/// concurrent fixture builds of the same pinned `FastMCP` environment
/// contend for exactly the same package index work. One fixture is built
/// first — the uv build and the managed server's connect both complete
/// before any transport is involved — and both drivers then observe the
/// same committed capability generation sequentially. The projection is
/// transport-independent, so `direct` and `stdio-jsonl` must return
/// byte-identical capability views.
///
/// Requires `uv` through the shared prerequisite: a local checkout without it
/// skips, a lane that makes the toolchain mandatory fails instead.
pub async fn capability_projection_covers_python_origins() {
    if crate::scripted_suites::common::provider_emulator::required_uv(
        "the Python capability origin projection",
    )
    .is_none()
    {
        return;
    }
    let fixture = ConformanceFixture::builder("conv_546b1efb-60d2-7124-9e5e-f4c0a6807ff6")
        .workspace_fixture(|workspace| {
            write_python_package(workspace, "py-echo", "Echoes arguments");
        })
        .build()
        .await;
    let mut projected = None;
    for _ in 0..2 {
        let driver = fixture.host.attach().unwrap();
        read_snapshot(&driver);
        let capabilities = complete_capabilities(&driver);
        let python = capabilities
            .tools
            .iter()
            .find(|tool| tool.name == "py_echo")
            .unwrap_or_else(|| {
                panic!(
                    "the Python package tool is discovered ({}): tools={:?} sources={:?}",
                    "native",
                    capabilities
                        .tools
                        .iter()
                        .map(|tool| tool.name.as_str())
                        .collect::<Vec<_>>(),
                    capabilities.sources
                )
            });
        assert!(
            matches!(
                &python.origin,
                ToolOrigin::ManagedPython { package } if package == "py-echo"
            ),
            "the origin is the canonical Managed Python package ({})",
            "native"
        );
        if let Some(first) = &projected {
            assert_eq!(
                *first, capabilities,
                "the capability projection is transport-independent"
            );
        } else {
            projected = Some(capabilities);
        }
    }
}

fn complete_capabilities(
    driver: &rustx::session_view::RuntimeAttachment,
) -> rustx::observation::capability_source::CapabilityView {
    let page = result(driver.capability());
    assert_eq!(page.domain, "capabilities");
    assert_eq!(page.total, 1);
    let revision = capability_field(driver, &page.read_cut, "capabilities", 0, "revision");

    macro_rules! rows {
        ($domain:literal) => {{
            let total = page
                .collections
                .iter()
                .find(|c| c.domain == $domain)
                .expect("capability collection")
                .total;
            let mut values = Vec::new();
            for offset in 0..total {
                values.push(capability_value(
                    driver,
                    &page.read_cut,
                    $domain,
                    offset,
                    &[],
                ));
            }
            values
        }};
    }
    rustx::observation::capability_source::CapabilityView {
        revision,
        tools: rows!("capabilities.tools"),
        available_tools: rows!("capabilities.available_tools"),
        skills: rows!("capabilities.skills"),
        sources: rows!("capabilities.sources"),
    }
}

/// MCP tools are projected with typed MCP origin metadata carrying the
/// server identity, and no MCP SDK or transport data reaches the wire.
///
/// `test_name` is the exact generated test path, which the fixture uses to
/// re-run this binary as the MCP server child process.
#[cfg(all(unix, feature = "mcp-fixture"))]
pub async fn capability_projection_covers_mcp_origins(test_name: &str) {
    use rustx::tools::mcp::fixture;

    if fixture::serve_if_fixture_mode(fixture::FixtureServer::from_env()).await {
        return;
    }
    let servers = rustx::tools::mcp::McpServerBindings::from([(
        rustx::runtime::identity::McpServerId::new("fixture"),
        rustx::tools::mcp::McpServerBinding {
            credentials: rustx::credentials::SourceCredentials::default(),
            transport: rustx::tools::mcp::McpTransportConfig::Stdio {
                program: std::env::current_exe()
                    .expect("test executable")
                    .display()
                    .to_string(),
                args: fixture::fixture_spawn_args(test_name),
                cwd: None,
                environment: std::collections::BTreeMap::from([(
                    fixture::FIXTURE_MODE_ENV.to_owned(),
                    "1".to_owned(),
                )]),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
    )]);
    let fixture = ConformanceFixture::builder(&conversation("mcp"))
        .mcp_servers(servers)
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    read_snapshot(&driver);

    let capabilities = complete_capabilities(&driver);
    assert!(capabilities.revision.get() >= 1);
    let mcp: Vec<_> = capabilities
        .tools
        .iter()
        .filter(|tool| matches!(tool.origin, ToolOrigin::Mcp { .. }))
        .collect();
    assert_eq!(
        mcp.iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["echo", "mutate", "slow"]
    );
    for tool in mcp {
        assert!(tool.output_schema.is_some());
        assert!(matches!(
            &tool.origin,
            ToolOrigin::Mcp { server_id , .. } if server_id.as_str() == "fixture"
        ));
    }
    let wire = serde_json::to_string(&capabilities).expect("the projection serializes");
    for forbidden in ["transport", "rmcp", "executor"] {
        assert!(
            !wire.contains(forbidden),
            "the wire projection must not carry `{forbidden}`"
        );
    }
}

pub async fn snapshot_and_cursor_linearize() {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation("cursor"))
        .script(vec![
            FakeStep::ParkUntilReleased(release_rx),
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ])
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (initial, initial_cursor) = read_snapshot(&driver);
    assert_eq!(
        initial.messages,
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );

    submit(&driver, "hello").await;
    await_model_parked(&fixture.model).await;

    let (mid, mid_cursor) = read_snapshot(&driver);
    assert!(mid_cursor > initial_cursor);
    assert_eq!(mid.messages.len(), 3);
    let reminder_id = assert_permission_reminder(&mid.messages).id.clone();

    subscribe(&driver, mid_cursor);
    release.send_replace(true);
    let view = receive_until(&driver, mid_cursor, is_settled).await;

    let (settled, settled_cursor) = read_snapshot(&driver);
    observe_through(&driver, view.cursor, settled_cursor).await;
    assert_eq!(settled.messages.len(), 4);
    assert_eq!(
        assert_permission_reminder(&settled.messages).id,
        reminder_id
    );
}

pub async fn stale_subscription_converges_without_repair() {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation("late"))
        .script(vec![
            FakeStep::ParkUntilReleased(release_rx),
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ])
        .build()
        .await;
    let driver = fixture.host.attach().unwrap();
    let (_, stale) = read_snapshot(&driver);

    submit(&driver, "go").await;
    await_model_parked(&fixture.model).await;
    fixture.host.projection_settled().await;

    subscribe(&driver, stale);
    let current = receive_until(&driver, stale, is_running).await;

    let (repaired, repaired_cursor) = read_snapshot(&driver);
    assert_eq!(current.snapshot.messages, repaired.messages);
    assert_eq!(
        repaired.messages.len(),
        3,
        "the inbound message, Agent Status and permission reminder committed"
    );
    let reminder = assert_permission_reminder(&repaired.messages);
    assert!(fixture.model.requests()[0].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
            if user.id == reminder.id)
    }));
    subscribe(&driver, repaired_cursor);

    let rustx::runtime::driver::InboundAdmission {
        inbound_sequence, ..
    } = submit(&driver, "again").await;
    let view = receive_until(&driver, repaired_cursor, |view| {
        view.snapshot
            .inbound
            .pending
            .iter()
            .any(|item| item.sequence == inbound_sequence)
    })
    .await;
    assert_eq!(view.snapshot.inbound.pending.len(), 1);

    release.send_replace(true);
}

#[must_use]
fn conversation(scenario: &str) -> String {
    common::identity::child_conversation_id(&format!("{}-{scenario}", "native")).into_string()
}
