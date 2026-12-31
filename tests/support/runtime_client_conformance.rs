//! Transport-independent Runtime Client conformance fixtures
//! (Issue #38).
//!
//! # Why this layer exists
//!
//! Issue #37 defined what the protocol *means*; Issue #38 defines how those
//! exact messages become a bounded local byte stream. A transport is
//! therefore correct exactly when it changes nothing semantic — and that is
//! only provable by running the same semantic scenarios through more than
//! one framing.
//!
//! ```text
//!            reusable semantic scenarios (this module)
//!                          |
//!            +-------------+-------------+
//!            |                           |
//!   DirectEndpointDriver          StdioJsonlDriver
//!   typed request                 typed request
//!     -> RuntimeClientEndpoint      -> JSONL bytes -> stdio session
//!     -> typed response/event       -> JSONL bytes -> typed response/event
//! ```
//!
//! This exercises the internal Runtime Client envelope contract: a native
//! host's typed request surface and the JSONL framing whose one production
//! consumer is a running child's read-only live inspection socket. External
//! clients use App Server, whose stdio and WebSocket bindings reuse the
//! scenario in `app_server_conformance.rs` instead.
//!
//! # What belongs here and what does not
//!
//! - Scenarios assert externally visible *semantics*: correlated responses,
//!   runtime-originated events, authoritative snapshots and cursors.
//! - Byte-level framing, record limits, stdout purity, and backpressure are
//!   transport-specific and live in the stdio framing tests instead.
//! - The in-crate host tests remain the synchronization/linearization
//!   authority; nothing here re-proves internal ordering.
//!
//! # Determinism
//!
//! No scenario proves anything with a sleep. Model parking (`FakeStep`
//! release/park channels), tool release notifies, and `watch` barriers
//! establish exact interleavings; the only time bounds are outer liveness
//! guards around whole waits.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use rustx::agent::{LifecycleError, PreToolDecision, PreToolPolicy, PreToolView};
use rustx::message::content::TextBlock;
use rustx::message::types::{ContentBlockIndex, MessageBlock, UserContentBlock};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::observation::tool::ForegroundToolState;
use rustx::runtime::identity::ToolExecutionId;
use rustx::runtime::types::CancellationReason;
use rustx::runtime_client::transport::stdio::{
    StdioSessionEnd, StdioTransportError, serve_stdio_jsonl_with_io,
};
use rustx::runtime_client::{
    EventDelivery, RequestId, RuntimeClientCursor, RuntimeClientEndpoint, RuntimeClientError,
    RuntimeClientEvent, RuntimeClientHost, RuntimeClientOutcome, RuntimeClientProtocolEvent,
    RuntimeClientRequest, RuntimeClientResponse, RuntimeClientResult, RuntimeClientSnapshot,
};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::types::{
    ToolCancellationPhase, ToolExecutionPolicy, ToolExecutionStatus, ToolOrigin,
};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use super::audit::assert_permission_reminder;
use super::fake::{FakeModel, FakeStep, FakeTool, ScriptedCall, await_started, success_result};
use crate::scripted_suites::common;

const LIVENESS_GUARD: Duration = Duration::from_secs(45);

pub trait RuntimeClientProtocolDriver: Send {
    fn request(&mut self, request: RuntimeClientRequest) -> BoxFuture<'_, RuntimeClientResponse>;

    fn next_event(&mut self) -> BoxFuture<'_, RuntimeClientProtocolEvent>;
}

pub trait DriverFactory: Send + Sync {
    fn name(&self) -> &'static str;

    fn connect(&self, host: &RuntimeClientHost) -> Box<dyn RuntimeClientProtocolDriver>;
}

pub struct DirectEndpointDriver {
    endpoint: RuntimeClientEndpoint,
}

impl DirectEndpointDriver {
    #[must_use]
    pub fn new(host: &RuntimeClientHost) -> Self {
        Self {
            endpoint: host.endpoint(),
        }
    }
}

impl RuntimeClientProtocolDriver for DirectEndpointDriver {
    fn request(&mut self, request: RuntimeClientRequest) -> BoxFuture<'_, RuntimeClientResponse> {
        Box::pin(async move { self.endpoint.handle_request_async(request).await })
    }

    fn next_event(&mut self) -> BoxFuture<'_, RuntimeClientProtocolEvent> {
        Box::pin(async move {
            match self.endpoint.next_event().await {
                EventDelivery::Event(event) => event,
                other => panic!("the subscription must stay open and contiguous, got {other:?}"),
            }
        })
    }
}

pub struct DirectDriverFactory;

impl DriverFactory for DirectDriverFactory {
    fn name(&self) -> &'static str {
        "direct"
    }

    fn connect(&self, host: &RuntimeClientHost) -> Box<dyn RuntimeClientProtocolDriver> {
        Box::new(DirectEndpointDriver::new(host))
    }
}

pub struct StdioJsonlDriver {
    /// The client's request stream (closing it is EOF for the session).
    to_session: Option<tokio::io::DuplexStream>,
    from_session: BufReader<tokio::io::DuplexStream>,
    buffered_events: VecDeque<RuntimeClientProtocolEvent>,
    has_subscription: bool,
    session: Option<tokio::task::JoinHandle<Result<StdioSessionEnd, StdioTransportError>>>,
}

const DRIVER_PIPE_BYTES: usize = 1024 * 1024;

impl StdioJsonlDriver {
    #[must_use]
    pub fn new(host: &RuntimeClientHost) -> Self {
        Self::over_endpoint(host.endpoint())
    }

    #[must_use]
    pub fn over_endpoint(endpoint: RuntimeClientEndpoint) -> Self {
        // Two independent pipes so each direction closes independently: a
        // dropped client request stream is EOF for the session while the
        // response stream stays readable.
        let (to_session, session_input) = tokio::io::duplex(DRIVER_PIPE_BYTES);
        let (session_output, from_session) = tokio::io::duplex(DRIVER_PIPE_BYTES);
        let session = tokio::spawn(async move {
            serve_stdio_jsonl_with_io(endpoint, session_input, session_output).await
        });
        Self {
            to_session: Some(to_session),
            from_session: BufReader::new(from_session),
            buffered_events: VecDeque::new(),
            has_subscription: false,
            session: Some(session),
        }
    }

    pub async fn finish(mut self) -> Result<StdioSessionEnd, StdioTransportError> {
        drop(self.to_session.take());
        let session = self.session.take().expect("the session runs once");
        tokio::time::timeout(LIVENESS_GUARD, session)
            .await
            .expect("the session must terminate after input closure")
            .expect("the session task must not panic")
    }

    async fn send(&mut self, request: &RuntimeClientRequest) {
        let mut record = serde_json::to_vec(request).expect("a Runtime Client request serializes");
        record.push(b'\n');
        let stream = self.to_session.as_mut().expect("the session is open");
        stream.write_all(&record).await.expect("write the record");
        stream.flush().await.expect("flush the record");
    }

    async fn receive(&mut self) -> OutboundRecord {
        let mut line = String::new();
        let read = self
            .from_session
            .read_line(&mut line)
            .await
            .expect("read one outbound record");
        assert!(
            read > 0,
            "the session closed the output stream unexpectedly"
        );
        assert!(
            line.ends_with('\n'),
            "every outbound record ends with exactly one LF"
        );
        let payload = &line[..line.len() - 1];
        assert!(
            !payload.is_empty(),
            "the transport never writes a blank record"
        );
        let value: serde_json::Value =
            serde_json::from_str(payload).expect("every outbound record is JSON");
        if value.get("cursor").is_some() {
            assert!(
                self.has_subscription,
                "a notification requires an acknowledged active subscription"
            );
            OutboundRecord::Event(
                serde_json::from_str(payload).expect("a notification decodes exactly"),
            )
        } else {
            OutboundRecord::Response(
                serde_json::from_str(payload).expect("a response decodes exactly"),
            )
        }
    }
}

#[allow(clippy::large_enum_variant)]
enum OutboundRecord {
    Response(RuntimeClientResponse),
    Event(RuntimeClientProtocolEvent),
}

impl RuntimeClientProtocolDriver for StdioJsonlDriver {
    fn request(&mut self, request: RuntimeClientRequest) -> BoxFuture<'_, RuntimeClientResponse> {
        Box::pin(async move {
            let id = request.id();
            self.send(&request).await;
            loop {
                match self.receive().await {
                    OutboundRecord::Response(response) => {
                        assert_eq!(
                            response.id, id,
                            "a response record correlates its request id exactly"
                        );
                        let subscription_state = match (&response.result, &response.error) {
                            (Some(RuntimeClientResult::Subscribed { .. }), None) => Some(true),
                            (Some(RuntimeClientResult::Detached), None) => Some(false),
                            _ => None,
                        };
                        if let Some(active) = subscription_state {
                            self.buffered_events.clear();
                            self.has_subscription = active;
                        }
                        return response;
                    }
                    OutboundRecord::Event(event) => self.buffered_events.push_back(event),
                }
            }
        })
    }

    fn next_event(&mut self) -> BoxFuture<'_, RuntimeClientProtocolEvent> {
        Box::pin(async move {
            assert!(self.has_subscription, "the subscription must be active");
            if let Some(event) = self.buffered_events.pop_front() {
                return event;
            }
            match self.receive().await {
                OutboundRecord::Event(event) => event,
                OutboundRecord::Response(response) => {
                    panic!("no request is outstanding, got response {response:?}")
                }
            }
        })
    }
}

pub struct StdioJsonlDriverFactory;

impl DriverFactory for StdioJsonlDriverFactory {
    fn name(&self) -> &'static str {
        "stdio-jsonl"
    }

    fn connect(&self, host: &RuntimeClientHost) -> Box<dyn RuntimeClientProtocolDriver> {
        Box::new(StdioJsonlDriver::new(host))
    }
}

#[must_use]
pub fn all_driver_factories() -> Vec<Box<dyn DriverFactory>> {
    vec![
        Box::new(DirectDriverFactory),
        Box::new(StdioJsonlDriverFactory),
    ]
}

pub async fn stdio_subscription_change_retires_buffered_notifications(detach: bool) {
    tokio::time::timeout(LIVENESS_GUARD, async {
        let fixture = ConformanceFixture::builder(&conversation(
            &StdioJsonlDriverFactory,
            if detach {
                "detach-buffer"
            } else {
                "resubscribe-buffer"
            },
        ))
        .script(one_turn_stop())
        .build()
        .await;
        let mut driver = StdioJsonlDriver::new(&fixture.host);
        let (_, cursor) = initialize(&mut driver, 1).await;
        submit(&mut driver, 2, "complete before replay").await;
        fixture.runtime.attempt_settlement(0).await;
        fixture.host.projection_settled().await;
        let (_, settled) = snapshot(&mut driver, 3).await;

        subscribe(&mut driver, 4, cursor).await;
        assert_ne!(driver.from_session.fill_buf().await.unwrap(), [] as [u8; 0]);
        snapshot(&mut driver, 5).await;
        let buffered = driver
            .buffered_events
            .front()
            .expect("the request buffered an old-subscription notification")
            .cursor;
        assert_eq!(buffered.get(), cursor.get() + 1);
        assert!(settled > buffered, "the completed turn has a replay suffix");

        let (_, through) = if detach {
            assert_eq!(
                result(
                    driver
                        .request(RuntimeClientRequest::Detach {
                            id: RequestId::new(6),
                        })
                        .await
                ),
                RuntimeClientResult::Detached
            );
            initialize(&mut driver, 7).await
        } else {
            let unavailable = RuntimeClientCursor::new(u64::MAX);
            let rejected = driver
                .request(RuntimeClientRequest::SubscribeEvents {
                    id: RequestId::new(6),
                    after_cursor: unavailable,
                })
                .await;
            assert!(matches!(
                error(rejected),
                RuntimeClientError::ResyncRequired { after_cursor, .. }
                    if after_cursor == unavailable
            ));
            assert_eq!(
                driver.buffered_events.front().map(|event| event.cursor),
                Some(buffered),
                "a rejected subscription preserves the current notification queue"
            );
            assert!(
                driver.has_subscription,
                "the original subscription stays active"
            );
            snapshot(&mut driver, 7).await
        };
        subscribe(&mut driver, 8, buffered).await;
        let replay = receive_until(&mut driver, buffered, |event| event.cursor == through).await;
        assert_eq!(settlements(&replay), 1);
        assert_eq!(driver.finish().await.unwrap(), StdioSessionEnd::InputEof);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await
    .expect("subscription replacement and replay must complete");
}

pub use crate::scripted_suites::support::runtime_client_fixture::{
    RuntimeClientFixture as ConformanceFixture, skill_location, write_python_package, write_skill,
};

#[must_use]
pub fn connect(
    fixture: &ConformanceFixture,
    factory: &dyn DriverFactory,
) -> Box<dyn RuntimeClientProtocolDriver> {
    factory.connect(&fixture.host)
}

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
pub fn result(response: RuntimeClientResponse) -> RuntimeClientResult {
    let id = response.id;
    match (response.result, response.error) {
        (Some(result), None) => result,
        (None, Some(error)) => {
            panic!("expected a successful result for request {id:?}, got error {error:?}");
        }
        other => panic!(
            "a response for request {id:?} carries exactly one of result/error, got {other:?}"
        ),
    }
}

#[must_use]
pub fn error(response: RuntimeClientResponse) -> RuntimeClientError {
    match (response.result, response.error) {
        (None, Some(error)) => error,
        (Some(result), None) => panic!("expected a typed error, got result {result:?}"),
        other => panic!("a response carries exactly one of result/error, got {other:?}"),
    }
}

pub async fn initialize(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
) -> (RuntimeClientSnapshot, RuntimeClientCursor) {
    let response = driver
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(id),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        })
        .await;
    assert_eq!(response.id, RequestId::new(id));
    let RuntimeClientResult::Initialized { .. } = result(response) else {
        panic!("initialize returns the initialized result");
    };
    snapshot(driver, id).await
}

pub async fn subscribe(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
    after_cursor: RuntimeClientCursor,
) {
    let response = driver
        .request(RuntimeClientRequest::SubscribeEvents {
            id: RequestId::new(id),
            after_cursor,
        })
        .await;
    assert_eq!(
        result(response),
        RuntimeClientResult::Subscribed { after_cursor }
    );
}

pub async fn submit(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
    message: &str,
) -> RuntimeClientResult {
    result(
        driver
            .request(RuntimeClientRequest::SubmitInbound {
                id: RequestId::new(id),
                content: text(message),
            })
            .await,
    )
}

pub async fn snapshot(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
) -> (RuntimeClientSnapshot, RuntimeClientCursor) {
    let RuntimeClientResult::Checkpoint { checkpoint } = result(
        driver
            .request(RuntimeClientRequest::CheckpointGet {
                id: RequestId::new(id),
            })
            .await,
    ) else {
        panic!("checkpoint_get returns the independent checkpoint result");
    };
    (checkpoint.snapshot, checkpoint.cursor)
}

pub async fn transcript_page(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
) -> rustx::observation::transcript::RuntimeClientTranscriptPage {
    let RuntimeClientResult::TranscriptPage { page } = result(
        driver
            .request(RuntimeClientRequest::TranscriptPageGet {
                id: RequestId::new(id),
                before_cursor: None,
                limit: 32,
            })
            .await,
    ) else {
        panic!("bounded native transcript page");
    };
    assert!(
        page.source_cut.is_some(),
        "the page carries its original immutable Source cut"
    );
    page
}

async fn capability_field<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
    cut: &rustx::observation::cut::CheckpointReadCut,
    domain: &str,
    item_offset: u64,
    field: &str,
) -> T {
    capability_value(driver, id, cut, domain, item_offset, vec![field.to_owned()]).await
}

async fn capability_value<T: serde::de::DeserializeOwned + schemars::JsonSchema>(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
    cut: &rustx::observation::cut::CheckpointReadCut,
    domain: &str,
    item_offset: u64,
    path: Vec<String>,
) -> T {
    use base64::Engine as _;
    let RuntimeClientResult::CheckpointValueChunk { chunk } = result(
        driver
            .request(RuntimeClientRequest::CheckpointValueRead {
                id: RequestId::new(id),
                cut: cut.clone(),
                domain: domain.to_owned(),
                item_offset,
                path: path.clone(),
                offset: 0,
                max_bytes: 65_536,
            })
            .await,
    ) else {
        panic!("selected bounded capability field");
    };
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
        rustx::runtime_client::checkpoint::CheckpointValueRepresentation::Utf8Text => {
            serde_json::Value::String(String::from_utf8(bytes).expect("original native text"))
        }
        rustx::runtime_client::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1 => {
            serde_json::from_slice(&bytes).expect("original native structural field")
        }
    };
    rustx::observation::bounded::decode_domain_value(value)
        .expect("typed original capability field")
}

pub fn transcript_tool_slots(
    page: &rustx::observation::transcript::RuntimeClientTranscriptPage,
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
        let descriptor: rustx::observation::transcript::RuntimeClientMessageDescriptor =
            rustx::observation::bounded::decode_domain_value(value.clone())
                .expect("typed finite native message descriptor");
        slots.extend(descriptor.tool_calls);
    }
    slots
}

pub async fn receive_until(
    driver: &mut dyn RuntimeClientProtocolDriver,
    after_cursor: RuntimeClientCursor,
    mut predicate: impl FnMut(&RuntimeClientProtocolEvent) -> bool,
) -> Vec<RuntimeClientProtocolEvent> {
    tokio::time::timeout(LIVENESS_GUARD, async {
        let mut expected = after_cursor.get();
        let mut seen = Vec::new();
        loop {
            let event = driver.next_event().await;
            expected += 1;
            assert_eq!(
                event.cursor.get(),
                expected,
                "one subscription observes strictly contiguous cursors"
            );
            match event.event.as_ref() {
                RuntimeClientEvent::ProjectionTransition { metadata, .. } => {
                    assert_eq!(metadata.read_cut.revision, event.cursor.get());
                }
                RuntimeClientEvent::ProjectionDelta { metadata, .. } => {
                    assert_eq!(metadata.read_cut.revision, event.cursor.get());
                    assert_eq!(metadata.base_cursor.get() + 1, event.cursor.get());
                }
                RuntimeClientEvent::CheckpointAdvanced { checkpoint, .. } => {
                    assert_eq!(checkpoint.cursor, event.cursor);
                    assert_eq!(checkpoint.read_cut.revision, event.cursor.get());
                    assert_eq!(
                        checkpoint.read_cut.conversation_id,
                        *checkpoint.snapshot.conversation_id()
                    );
                }
                _ => panic!("one complete native transition"),
            }
            let matched = predicate(&event);
            seen.push(event);
            if matched {
                return seen;
            }
        }
    })
    .await
    .expect("the observation stream must not stall")
}

async fn receive_read_domain_suffix(
    driver: &mut dyn RuntimeClientProtocolDriver,
    after: RuntimeClientCursor,
    through: RuntimeClientCursor,
) {
    assert!(through >= after);
    if through == after {
        return;
    }
    let suffix = receive_until(driver, after, |event| event.cursor == through).await;
    assert!(
        suffix
            .iter()
            .all(|event| event.event.facts().iter().any(|fact| matches!(
                fact,
                RuntimeClientEvent::TraceChanged
                    | RuntimeClientEvent::ReadDomainsUpdated { .. }
                    | RuntimeClientEvent::ReadDomainsPatched { .. }
            )))
    );
}

#[must_use]
pub fn settlements(events: &[RuntimeClientProtocolEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            event
                .event
                .facts()
                .iter()
                .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
        })
        .count()
}

pub async fn await_model_parked(model: &FakeModel) {
    let mut parked = model.parked();
    tokio::time::timeout(LIVENESS_GUARD, parked.wait_for(|parked| *parked))
        .await
        .expect("the model must park")
        .expect("the model park channel stays open");
}

pub async fn initialize_admits_the_attachment(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "init"))
        .build()
        .await;
    fixture.host.projection_settled().await;
    let inner = fixture
        .host
        .weak_inner()
        .upgrade()
        .expect("the fixture owns its resident host");
    inner.park_projection_worker();
    let mut driver = connect(&fixture, factory);

    let response = driver
        .request(RuntimeClientRequest::CheckpointGet {
            id: RequestId::new(1),
        })
        .await;
    assert_eq!(error(response), RuntimeClientError::NotAttached);

    let response = driver
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(2),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        })
        .await;
    assert_eq!(response.id, RequestId::new(2));
    let RuntimeClientResult::Initialized {
        attachment_id,
        conversation_id,
        agent_id,
        ..
    } = result(response)
    else {
        panic!("initialize returns the initialized result");
    };
    assert!(
        !attachment_id.as_str().is_empty(),
        "the runtime allocated the attachment identity"
    );
    assert_eq!(conversation_id.as_str(), conversation(factory, "init"));
    assert_eq!(agent_id.as_str(), "agent-a");
    let (snapshot, cursor) = snapshot(&mut *driver, 2).await;
    assert_eq!(snapshot.conversation_id(), &conversation_id);

    let (_, again) = snapshot_of(&mut *driver, 3).await;
    assert_eq!(again, cursor);
    inner.unpark_projection_worker();
}

pub async fn unsupported_protocol_version_is_typed(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "version"))
        .build()
        .await;
    let mut driver = connect(&fixture, factory);

    let previous = rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION - 1;
    let old = driver
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(6),
            protocol_version: previous,
        })
        .await;
    assert_eq!(old.id, RequestId::new(6));
    assert_eq!(
        error(old),
        RuntimeClientError::UnsupportedProtocolVersion {
            supported: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
            requested: previous,
        }
    );

    let future = rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION + 1;
    let response = driver
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(7),
            protocol_version: future,
        })
        .await;
    assert_eq!(response.id, RequestId::new(7));
    assert_eq!(
        error(response),
        RuntimeClientError::UnsupportedProtocolVersion {
            supported: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
            requested: future,
        }
    );

    let response = driver
        .request(RuntimeClientRequest::CheckpointGet {
            id: RequestId::new(8),
        })
        .await;
    assert_eq!(error(response), RuntimeClientError::NotAttached);
    initialize(&mut *driver, 10).await;
}

pub async fn responses_correlate_request_ids(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "correlate"))
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    initialize(&mut *driver, 100).await;

    for id in [7_u64, 3, 4096, u64::MAX, 3] {
        let response = driver
            .request(RuntimeClientRequest::CheckpointGet {
                id: RequestId::new(id),
            })
            .await;
        assert_eq!(
            response.id,
            RequestId::new(id),
            "the response echoes the client-chosen request id"
        );
        assert!(response.error.is_none());
    }
}

pub async fn generated_attachments(factory: &dyn DriverFactory, history: &[(u64, bool)]) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "attachments"))
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    initialize(&mut *driver, 1).await;
    for &(number, reconnect) in history {
        let id = RequestId::new(number);
        if reconnect {
            let detached = driver.request(RuntimeClientRequest::Detach { id }).await;
            assert_eq!(detached.id, id);
            assert_eq!(result(detached), RuntimeClientResult::Detached);
            let stale = driver
                .request(RuntimeClientRequest::CheckpointGet { id })
                .await;
            assert_eq!(stale.id, id);
            assert_eq!(error(stale), RuntimeClientError::NotAttached);
            initialize(&mut *driver, number).await;
        }
        let current = driver
            .request(RuntimeClientRequest::CheckpointGet { id })
            .await;
        assert_eq!(current.id, id);
        assert!(current.error.is_none());
    }
}

pub async fn a_second_attachment_is_rejected(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "second"))
        .build()
        .await;
    let mut first = connect(&fixture, factory);
    let mut second = connect(&fixture, factory);

    let response = first
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(1),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        })
        .await;
    let RuntimeClientResult::Initialized {
        attachment_id: first_id,
        ..
    } = result(response)
    else {
        panic!("initialized");
    };

    let response = second
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(1),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        })
        .await;
    let RuntimeClientResult::Initialized { attachment_id, .. } = result(response) else {
        panic!("shared initialization");
    };
    assert_ne!(attachment_id, first_id);

    let (_, _) = snapshot_of(&mut *first, 2).await;
}

pub async fn detach_then_reinitialize(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "detach"))
        .script(one_turn_stop())
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;
    submit(&mut *driver, 3, "hello").await;
    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    let event_cursor = events.last().expect("at least one event").cursor;
    let (settled_snapshot, settled_cursor) = snapshot_of(&mut *driver, 30).await;
    let reminder_id = assert_permission_reminder(&settled_snapshot.messages)
        .id
        .clone();
    receive_read_domain_suffix(&mut *driver, event_cursor, settled_cursor).await;

    let response = driver
        .request(RuntimeClientRequest::Detach {
            id: RequestId::new(4),
        })
        .await;
    assert_eq!(result(response), RuntimeClientResult::Detached);

    let response = driver
        .request(RuntimeClientRequest::CheckpointGet {
            id: RequestId::new(5),
        })
        .await;
    assert_eq!(error(response), RuntimeClientError::NotAttached);

    let response = driver
        .request(RuntimeClientRequest::Initialize {
            id: RequestId::new(6),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        })
        .await;
    let RuntimeClientResult::Initialized { .. } = result(response) else {
        panic!("initialized");
    };
    let (snapshot, reattached) = snapshot(&mut *driver, 6).await;
    subscribe(&mut *driver, 7, settled_cursor).await;
    receive_read_domain_suffix(&mut *driver, settled_cursor, reattached).await;
    assert_eq!(
        snapshot.messages.len(),
        4,
        "the settled attempt and canonical history survived detach"
    );
    assert_eq!(
        assert_permission_reminder(&snapshot.messages).id,
        reminder_id
    );
    assert_eq!(snapshot.messages, settled_snapshot.messages);
}

pub async fn shutdown_is_not_detach(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "shutdown"))
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (before, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;

    let response = driver
        .request(RuntimeClientRequest::Shutdown {
            id: RequestId::new(3),
        })
        .await;
    assert_eq!(result(response), RuntimeClientResult::ShutdownCompleted);

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::RuntimeShutdown))
    })
    .await;
    assert_eq!(
        events
            .iter()
            .flat_map(|event| event.event.facts())
            .filter(|fact| matches!(fact, RuntimeClientEvent::RuntimeShutdown))
            .count(),
        1,
        "exactly one native shutdown fact, independent of ancillary publications"
    );

    let response = driver
        .request(RuntimeClientRequest::SubmitInbound {
            id: RequestId::new(4),
            content: text("late"),
        })
        .await;
    assert_eq!(error(response), RuntimeClientError::RuntimeShutdown);

    let (after, _) = snapshot_of(&mut *driver, 5).await;
    assert_eq!(after.messages, before.messages);
    let _: rustx::observation::capability_source::CapabilityView =
        super::super::common::native_domain_single(result(
            driver
                .request(RuntimeClientRequest::CapabilityGet {
                    id: RequestId::new(6),
                })
                .await,
        ));
}

pub async fn submission_acceptance_is_not_settlement(factory: &dyn DriverFactory) {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation(factory, "accept"))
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
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;

    let accepted = submit(&mut *driver, 3, "hello").await;
    let RuntimeClientResult::InboundAccepted {
        message_id,
        inbound_sequence,
    } = accepted
    else {
        panic!("submit_inbound is accepted");
    };
    assert_eq!(
        inbound_sequence.get(),
        1,
        "the runtime assigned the sequence"
    );
    assert!(
        message_id
            .as_str()
            .starts_with(&conversation(factory, "accept")),
        "the runtime owns the canonical message identity"
    );

    let observed = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptStarted { .. }))
    })
    .await;
    await_model_parked(&fixture.model).await;
    assert_eq!(
        settlements(&observed),
        0,
        "acceptance is not settlement: nothing terminal was published yet"
    );
    let last = observed.last().expect("at least the start").cursor;

    release.send_replace(true);
    let rest = receive_until(&mut *driver, last, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    assert_eq!(
        settlements(&rest),
        1,
        "terminal settlement appears exactly once"
    );
    assert!(
        rest.iter()
            .any(|event| event.event.facts().iter().any(|fact| matches!(fact, RuntimeClientEvent::BlockContentAdvanced { kind, .. } if kind == "text"))),
        "streaming assistant output is projected"
    );
    assert!(
        rest.iter()
            .any(|event| event.event.facts().iter().any(|fact| matches!(
                fact,
                RuntimeClientEvent::AttemptSettled {
                    outcome: RuntimeClientOutcome::Completed { .. },
                    ..
                }
            )))
    );

    let (snapshot, snapshot_cursor) = snapshot_of(&mut *driver, 4).await;
    receive_read_domain_suffix(
        &mut *driver,
        rest.last().expect("settled").cursor,
        snapshot_cursor,
    )
    .await;
    assert_eq!(snapshot.messages.len(), 4);
    let reminder = assert_permission_reminder(&snapshot.messages);
    assert!(fixture.model.requests()[0].messages.iter().any(|message| {
        matches!(message, rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
            if user.id == reminder.id)
    }));
    assert!(matches!(
        snapshot.attempt.expect("attempt").phase,
        rustx::runtime_client::RuntimeClientAttemptPhase::Settled { .. }
    ));
}

pub async fn inbound_batches_and_drains(factory: &dyn DriverFactory) {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation(factory, "batch"))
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
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;

    submit(&mut *driver, 3, "first").await;
    let started = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptStarted { .. }))
    })
    .await;
    let observed = started.last().expect("the attempt started").cursor;
    await_model_parked(&fixture.model).await;

    let RuntimeClientResult::InboundAccepted {
        message_id: queued_id,
        inbound_sequence,
    } = submit(&mut *driver, 4, "second").await
    else {
        panic!("submit_inbound is accepted while busy");
    };
    assert_eq!(inbound_sequence.get(), 2);

    let (busy, _) = snapshot_of(&mut *driver, 5).await;
    assert_eq!(busy.inbound.pending.len(), 1);
    assert_eq!(busy.inbound.pending[0].sequence, inbound_sequence);
    assert_eq!(busy.inbound.pending[0].message.id, queued_id);

    release.send_replace(true);
    let events = receive_until(&mut *driver, observed, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    let drains: Vec<_> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::InboundDrained {
                watermark,
                count,
                message_ids,
            } => Some((*watermark, *count, message_ids.clone())),
            _ => None,
        })
        .collect();
    let drained = drains
        .iter()
        .find(|(watermark, _, _)| *watermark == inbound_sequence)
        .expect("the queued message drains into the next turn");
    assert_eq!(drained.1, 1);
    assert!(
        drained.2.is_empty(),
        "the finite native drain carries its watermark/count, not copied message identities"
    );
    let requests = fixture.model.requests();
    assert!(requests.iter().skip(1).any(|request| request.messages.iter().any(|message| matches!(
        message, rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == queued_id
    ))), "the actual adopted continuation contains the exact admitted message");

    let (settled, _) = snapshot_of(&mut *driver, 6).await;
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

pub async fn cancellation_is_acceptance_not_settlement(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "cancel"))
        .script(vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilCancelled,
        ])
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;

    let response = driver
        .request(RuntimeClientRequest::CancelCurrentAttempt {
            id: RequestId::new(3),
        })
        .await;
    assert_eq!(error(response), RuntimeClientError::NoCurrentAttempt);

    submit(&mut *driver, 4, "go").await;
    let started = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptStarted { .. }))
    })
    .await;
    let last = started.last().expect("started").cursor;

    let RuntimeClientResult::AttemptCancellationAccepted { attempt_id } = result(
        driver
            .request(RuntimeClientRequest::CancelCurrentAttempt {
                id: RequestId::new(5),
            })
            .await,
    ) else {
        panic!("cancellation is accepted");
    };

    let events = receive_until(&mut *driver, last, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    assert_eq!(settlements(&events), 1);
    assert!(events.iter().any(|event| event.event.facts().iter().any(
        |fact| matches!(fact, RuntimeClientEvent::AttemptSettled {
            attempt_id: settled,
            outcome: RuntimeClientOutcome::Cancelled { .. },
        } if *settled == attempt_id)
    )));
}

struct BeforeStartPolicy {
    entered: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Receiver<bool>,
}

impl PreToolPolicy for BeforeStartPolicy {
    fn evaluate<'a>(
        &'a self,
        _view: &'a PreToolView<'a>,
        _cancellation: &'a rustx::runtime::cancellation::ExecutionCancellation,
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

pub async fn before_start_cancellation_repairs_runtime_client(factory: &dyn DriverFactory) {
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
    let fixture = ConformanceFixture::builder(&conversation(factory, "before-start"))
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

    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;
    submit(&mut *driver, 3, "run then cancel").await;

    tokio::time::timeout(
        LIVENESS_GUARD,
        entered_rx.wait_for(|is_entered| *is_entered),
    )
    .await
    .expect("the real runtime must reach the pre-tool boundary")
    .expect("the pre-tool gate stays open");

    let RuntimeClientResult::AttemptCancellationAccepted { attempt_id } = result(
        driver
            .request(RuntimeClientRequest::CancelCurrentAttempt {
                id: RequestId::new(4),
            })
            .await,
    ) else {
        panic!("the protocol cancellation is accepted for the current attempt");
    };
    release.send_replace(true);

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    assert_eq!(settlements(&events), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| event
                .event
                .facts()
                .iter()
                .any(|fact| matches!(fact, RuntimeClientEvent::ToolExecutionStarted { .. })))
            .count(),
        0,
        "BeforeStart publishes no execution-start fact"
    );
    let settlements: Vec<_> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolResultCommitted {
                occurrence, result, ..
            } => Some((occurrence, result)),
            _ => None,
        })
        .collect();
    assert_eq!(
        settlements.len(),
        1,
        "one canonical result commits without inventing an execution settlement"
    );
    assert_eq!(
        events
            .iter()
            .flat_map(|event| event.event.facts())
            .filter(|fact| matches!(fact, RuntimeClientEvent::ToolExecutionSettled { .. }))
            .count(),
        0,
        "BeforeStart has no native execution-terminal Journal fact"
    );
    assert!(matches!(
        settlements[0].1.status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: ToolCancellationPhase::BeforeStart,
        }
    ));

    let (snapshot, snapshot_cursor) = snapshot_of(&mut *driver, 5).await;
    receive_read_domain_suffix(
        &mut *driver,
        events.last().expect("settlement event").cursor,
        snapshot_cursor,
    )
    .await;
    let tool_message = snapshot
        .messages
        .iter()
        .find_map(|message| match message {
            rustx::message::types::MessageBlock::Tool(tool)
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
    let page = transcript_page(&mut *driver, 6).await;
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
    assert_eq!(&foreground[0].occurrence, settlements[0].0);
    assert!(
        matches!(foreground[0].state, ForegroundToolState::Assembled { .. }),
        "canonical cancellation must not fabricate execution settlement"
    );
    assert_eq!(
        foreground[0].committed_result.as_ref(),
        Some(tool_message.result.as_ref())
    );
    assert_eq!(tool_message.result.as_ref(), settlements[0].1);
    assert_eq!(Some(&attempt_id), attempt.attempt_id.as_ref());
    assert!(calls.borrow().is_empty(), "the executor was never invoked");
}

pub async fn foreground_tool_lifecycle(factory: &dyn DriverFactory) {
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
    let fixture = ConformanceFixture::builder(&conversation(factory, "tool"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;
    submit(&mut *driver, 3, "run the tool").await;

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;

    let lifecycle: Vec<&str> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolCallStarted { .. } => Some("call_started"),
            RuntimeClientEvent::ToolCallAssembled { .. } => Some("call_assembled"),
            RuntimeClientEvent::ToolExecutionStarted { .. } => Some("execution_started"),
            RuntimeClientEvent::ToolExecutionSettled { .. } => Some("execution_settled"),
            _ => None,
        })
        .collect();
    assert_eq!(
        lifecycle,
        vec![
            "call_started",
            "call_assembled",
            "execution_started",
            "execution_settled"
        ]
    );
    for event in events.iter().flat_map(|event| event.event.facts()) {
        match event {
            RuntimeClientEvent::ToolExecutionStarted {
                tool_call_id,
                tool_id,
                ..
            }
            | RuntimeClientEvent::ToolExecutionSettled {
                tool_call_id,
                tool_id,
                ..
            } => {
                assert_eq!(
                    tool_call_id
                        .as_ref()
                        .expect("small fixture call ID")
                        .as_str(),
                    "call-1"
                );
                assert_eq!(
                    tool_id.as_ref().expect("small fixture tool ID").as_str(),
                    "tool-alpha"
                );
            }
            _ => {}
        }
    }

    let requests = fixture.model.requests();
    assert_eq!(requests.len(), 2, "the tool result continued the turn");
    assert!(
        requests[1].messages.iter().any(|message| matches!(
            message,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(tool))
                if tool.tool_call_id.as_str() == "call-1"
        )),
        "the continuation carries the committed tool result"
    );

    let (snapshot, _) = snapshot_of(&mut *driver, 4).await;
    assert!(
        snapshot.attempt.expect("attempt").foreground.is_empty(),
        "the later stopping request has no foreground calls"
    );
    let page = transcript_page(&mut *driver, 5).await;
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

pub async fn parallel_tools_keep_independent_identities(factory: &dyn DriverFactory) {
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

    let fixture = ConformanceFixture::builder(&conversation(factory, "parallel"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;

    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;
    submit(&mut *driver, 3, "run both").await;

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

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    controller.await.expect("controller");

    let mut started: Vec<&str> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolExecutionStarted { tool_call_id, .. } => Some(
                tool_call_id
                    .as_ref()
                    .expect("small fixture call ID")
                    .as_str(),
            ),
            _ => None,
        })
        .collect();
    let settled: Vec<&str> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolExecutionSettled { tool_call_id, .. } => Some(
                tool_call_id
                    .as_ref()
                    .expect("small fixture call ID")
                    .as_str(),
            ),
            _ => None,
        })
        .collect();
    started.sort_unstable();
    assert_eq!(started, vec!["call-a", "call-b"]);
    assert_eq!(
        settled,
        vec!["call-b", "call-a"],
        "the client sees each completion as it commits"
    );

    let (snapshot, _) = snapshot_of(&mut *driver, 4).await;
    assert!(
        snapshot.attempt.expect("attempt").foreground.is_empty(),
        "the later stopping request has no foreground calls"
    );
    let page = transcript_page(&mut *driver, 5).await;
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
pub async fn background_execution_lifecycle(factory: &dyn DriverFactory) {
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

    let fixture = ConformanceFixture::builder(&conversation(factory, "background"))
        .script(first)
        .script(one_turn_stop())
        .tools(tools)
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (_, cursor) = initialize(&mut *driver, 1).await;
    subscribe(&mut *driver, 2, cursor).await;
    submit(&mut *driver, 3, "dispatch").await;

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::JobUpdated { .. }))
    })
    .await;
    let RuntimeClientEvent::JobUpdated { job: execution, .. } = events
        .last()
        .expect("a dispatch transition")
        .event
        .facts()
        .iter()
        .find(|fact| matches!(fact, RuntimeClientEvent::JobUpdated { .. }))
        .expect("native job fact")
    else {
        panic!("background transition");
    };
    let execution_id = execution.job_id.clone();
    assert_eq!(
        execution
            .tool_id
            .as_ref()
            .expect("finite fixture identity")
            .as_str(),
        "tool-bg"
    );
    let mut last = events.last().expect("dispatch").cursor;

    let running = |event: &RuntimeClientProtocolEvent| {
        event.event.facts().iter().any(|fact| {
            matches!(fact, RuntimeClientEvent::JobUpdated { job, .. }
                if job.job_id == execution_id
                    && job.state == rustx::tools::background::BackgroundLifecycle::Running)
        })
    };
    if !events.iter().any(running) {
        let started = receive_until(&mut *driver, last, running).await;
        last = started.last().expect("the same Job reached Running").cursor;
    }

    let RuntimeClientResult::DomainPage { page } = result(
        driver
            .request(RuntimeClientRequest::JobStatus {
                id: RequestId::new(4),
                job_id: execution_id.clone(),
            })
            .await,
    ) else {
        panic!("background_status returns the bounded native registry page");
    };
    assert_eq!(page.items.len(), 1);
    let execution: rustx::runtime_client::RuntimeClientJob =
        rustx::observation::structural_json::decode(
            page.items[0].value.clone().expect("small job inline"),
        )
        .expect("native job");
    assert_eq!(execution.job_id, execution_id);
    let response = driver
        .request(RuntimeClientRequest::JobStatus {
            id: RequestId::new(5),
            job_id: ToolExecutionId::new("exec_52f6ba2f-c6d4-7c0a-84b7-94d48bbf97a2"),
        })
        .await;
    assert_eq!(
        error(response),
        RuntimeClientError::UnknownBackgroundExecution {
            execution_id: ToolExecutionId::new("exec_52f6ba2f-c6d4-7c0a-84b7-94d48bbf97a2"),
        }
    );

    let RuntimeClientResult::JobCancellationAccepted { job_id } = result(
        driver
            .request(RuntimeClientRequest::JobCancel {
                id: RequestId::new(6),
                job_id: execution_id.clone(),
            })
            .await,
    ) else {
        panic!("background_cancel is accepted");
    };
    assert_eq!(job_id, execution_id);
    let RuntimeClientResult::JobOutcome { job_id, state } = result(
        driver
            .request(RuntimeClientRequest::JobWait {
                id: RequestId::new(7),
                job_id: execution_id.clone(),
            })
            .await,
    ) else {
        panic!("the separate native wait observes physical terminal settlement");
    };
    assert_eq!(job_id, execution_id);
    assert!(state.is_terminal());

    loop {
        let events = receive_until(&mut *driver, last, |event| {
            event
                .event
                .facts()
                .iter()
                .any(|fact| matches!(fact, RuntimeClientEvent::JobUpdated { .. }))
        })
        .await;
        last = events.last().expect("a transition").cursor;
        let RuntimeClientEvent::JobUpdated { job: execution, .. } = events
            .last()
            .expect("a transition")
            .event
            .facts()
            .iter()
            .find(|fact| matches!(fact, RuntimeClientEvent::JobUpdated { .. }))
            .expect("native job fact")
        else {
            panic!("background transition");
        };
        if execution.state.is_terminal() {
            assert_eq!(execution.job_id, execution_id);
            assert!(
                execution.result.is_some(),
                "a terminal registry record carries its bounded result"
            );
            break;
        }
    }
}

pub async fn agent_status_is_runtime_owned(factory: &dyn DriverFactory) {
    let fixture = ConformanceFixture::builder(&conversation(factory, "status"))
        .script(one_turn_stop())
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    let (initial, cursor) = initialize(&mut *driver, 1).await;
    assert!(
        initial.statuses.is_empty(),
        "no status exists before the first turn"
    );
    subscribe(&mut *driver, 2, cursor).await;
    let RuntimeClientResult::InboundAccepted { message_id, .. } =
        submit(&mut *driver, 3, "hello").await
    else {
        panic!("accepted");
    };

    let events = receive_until(&mut *driver, cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    let composed: Vec<_> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::AgentStatusComposed { turn, status, .. } => Some((
                *turn,
                status
                    .status_message_id
                    .clone()
                    .expect("native inline status identity"),
                status
                    .opportunities
                    .fresh_inbound
                    .as_ref()
                    .expect("FreshInbound is populated by the current producer")
                    .target_message_id
                    .clone()
                    .expect("native inline FreshInbound identity"),
                status.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(composed.len(), 1, "one composition per fresh inbound turn");
    let (turn, status_message_id, target, status) = &composed[0];
    assert_eq!(*turn, 1);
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

    let (snapshot, _) = snapshot_of(&mut *driver, 4).await;
    assert_eq!(
        snapshot.statuses.as_slice(),
        std::slice::from_ref(status.as_ref())
    );
    assert!(snapshot.messages.iter().any(|message| {
        matches!(
            message,
            rustx::message::types::MessageBlock::User(user)
                if user.id == *status_message_id
        )
    }));
}

pub async fn capability_projection_is_deterministic(factory: &dyn DriverFactory) {
    let mut base = ToolRegistry::new();
    let description = "x".repeat(rustx::observation::bounded::CHECKPOINT_ITEM_BYTES);
    let mut list_files = common::tool_policies(
        "list_files",
        "tool-list-files",
        ToolExecutionPolicy::ForegroundOnly,
    );
    list_files.description.clone_from(&description);
    FakeTool::new(list_files, success_result("listed")).register(&mut base);

    let fixture = ConformanceFixture::builder(&conversation(factory, "capability"))
        .tools(base)
        .native_tools()
        .agent_activation(rustx::capabilities::AgentActivation {
            profile: {
                let mut profile = rustx::capabilities::AgentActivation::default().profile;
                profile.tools.mode = rustx::capabilities::selection::CodeMode::Direct;
                profile.tools.native = [(
                    "read".into(),
                    rustx::capabilities::selection::SourceExposure::Direct,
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
    let mut driver = connect(&fixture, factory);
    initialize(&mut *driver, 1).await;

    let RuntimeClientResult::DomainPage { page } = result(
        driver
            .request(RuntimeClientRequest::CapabilityGet {
                id: RequestId::new(2),
            })
            .await,
    ) else {
        panic!("bounded capability page");
    };
    assert_eq!(page.domain, "capabilities");
    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    let (captured, _) = snapshot_of(&mut *driver, 4).await;
    let capabilities = captured.capabilities;
    let revision: rustx::runtime::identity::CapabilityRevision = capability_field(
        &mut *driver,
        15,
        &page.read_cut,
        "capabilities",
        0,
        "revision",
    )
    .await;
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
    let RuntimeClientResult::CheckpointPage { page: rows } = result(
        driver
            .request(RuntimeClientRequest::CheckpointPageGet {
                id: RequestId::new(16),
                cut: page.read_cut.clone(),
                domain: tools.domain.clone(),
                offset: 0,
                limit: 1,
            })
            .await,
    ) else {
        panic!("original tool declaration page");
    };
    assert_eq!(rows.read_cut, page.read_cut);
    assert_eq!(rows.domain, tools.domain);
    assert_eq!(rows.total, tools.total);
    assert_eq!(rows.next_offset, Some(1));
    assert_eq!(rows.items.len(), 1);
    assert_eq!(rows.items[0].offset, 0);
    assert!(rows.items[0].deferred);
    assert!(rows.items[0].value.is_none());
    let original: String = capability_field(
        &mut *driver,
        17,
        &page.read_cut,
        &tools.domain,
        0,
        "description",
    )
    .await;
    assert_eq!(original, description);

    let mut names = Vec::new();
    for index in 0..tools.total {
        names.push(
            capability_field::<String>(
                &mut *driver,
                20 + index,
                &page.read_cut,
                "capabilities.tools",
                index,
                "name",
            )
            .await,
        );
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
    let origin: ToolOrigin = capability_field(
        &mut *driver,
        12,
        &page.read_cut,
        "capabilities.tools",
        0,
        "origin",
    )
    .await;
    assert_eq!(
        origin,
        ToolOrigin::Host {
            namespace: None,
            name: "list_files".into()
        }
    );
    let skill: String = capability_field(
        &mut *driver,
        13,
        &page.read_cut,
        "capabilities.skills",
        0,
        "name",
    )
    .await;
    assert_eq!(skill, "skill-readme");
    let location: String = capability_field(
        &mut *driver,
        14,
        &page.read_cut,
        "capabilities.skills",
        0,
        "location",
    )
    .await;
    assert_eq!(
        location,
        skill_location(
            fixture.runtime.tool_runtime().workspace().root(),
            "skill-readme"
        )
    );

    let RuntimeClientResult::DomainPage { page: again } = result(
        driver
            .request(RuntimeClientRequest::CapabilityGet {
                id: RequestId::new(3),
            })
            .await,
    ) else {
        panic!("bounded capability page");
    };
    assert_eq!(again, page);
    let (snapshot, _) = snapshot_of(&mut *driver, 4).await;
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
    for factory in all_driver_factories() {
        let mut driver = connect(&fixture, &*factory);
        initialize(&mut *driver, 1).await;
        let capabilities = complete_capabilities(&mut *driver).await;
        let python = capabilities
            .tools
            .iter()
            .find(|tool| tool.name == "py_echo")
            .unwrap_or_else(|| {
                panic!(
                    "the Python package tool is discovered ({}): tools={:?} sources={:?}",
                    factory.name(),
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
            factory.name()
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

async fn complete_capabilities(
    driver: &mut dyn RuntimeClientProtocolDriver,
) -> rustx::observation::capability_source::CapabilityView {
    let RuntimeClientResult::DomainPage { page } = result(
        driver
            .request(RuntimeClientRequest::CapabilityGet {
                id: RequestId::new(2),
            })
            .await,
    ) else {
        panic!("capability page")
    };
    assert_eq!(page.domain, "capabilities");
    assert_eq!(page.total, 1);
    let revision = capability_field(driver, 3, &page.read_cut, "capabilities", 0, "revision").await;
    let mut id = 3;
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
                id += 1;
                values.push(
                    capability_value(driver, id, &page.read_cut, $domain, offset, vec![]).await,
                );
            }
            values
        }};
    }
    rustx::observation::capability_source::CapabilityView {
        revision,
        tools: rows!("capabilities.tools"),
        configured_tools: rows!("capabilities.configured_tools"),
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
pub async fn capability_projection_covers_mcp_origins(
    factory: &dyn DriverFactory,
    test_name: &str,
) {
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
            policy: rustx::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
    )]);
    let fixture = ConformanceFixture::builder(&conversation(factory, "mcp"))
        .mcp_servers(servers)
        .build()
        .await;
    let mut driver = connect(&fixture, factory);
    initialize(&mut *driver, 1).await;

    let capabilities = complete_capabilities(&mut *driver).await;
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

pub async fn snapshot_and_cursor_linearize(factory: &dyn DriverFactory) {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation(factory, "cursor"))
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
    let mut driver = connect(&fixture, factory);
    let (initial, initial_cursor) = initialize(&mut *driver, 1).await;
    assert_eq!(
        initial.messages,
        [] as [crate::message::types::MessageBlock; 0]
    );

    submit(&mut *driver, 2, "hello").await;
    await_model_parked(&fixture.model).await;

    let (mid, mid_cursor) = snapshot_of(&mut *driver, 3).await;
    assert!(mid_cursor > initial_cursor);
    assert_eq!(mid.messages.len(), 3);
    let reminder_id = assert_permission_reminder(&mid.messages).id.clone();

    subscribe(&mut *driver, 4, mid_cursor).await;
    release.send_replace(true);
    let events = receive_until(&mut *driver, mid_cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    assert_ne!(
        events,
        [] as [crate::runtime_client::types::RuntimeClientProtocolEvent; 0]
    );

    let (settled, settled_cursor) = snapshot_of(&mut *driver, 5).await;
    receive_read_domain_suffix(
        &mut *driver,
        events.last().expect("settled").cursor,
        settled_cursor,
    )
    .await;
    assert_eq!(settled.messages.len(), 4);
    assert_eq!(
        assert_permission_reminder(&settled.messages).id,
        reminder_id
    );
}

pub async fn resync_required_and_snapshot_repair(factory: &dyn DriverFactory) {
    let (release, release_rx) = super::fake::model_release();
    let fixture = ConformanceFixture::builder(&conversation(factory, "resync"))
        .replay_limit(Some(2))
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
    let mut driver = connect(&fixture, factory);
    let (_, stale) = initialize(&mut *driver, 1).await;

    submit(&mut *driver, 2, "go").await;
    await_model_parked(&fixture.model).await;
    fixture.host.projection_settled().await;

    let response = driver
        .request(RuntimeClientRequest::SubscribeEvents {
            id: RequestId::new(3),
            after_cursor: stale,
        })
        .await;
    let RuntimeClientError::ResyncRequired {
        after_cursor,
        earliest_serviceable,
    } = error(response)
    else {
        panic!("an evicted cursor is unserviceable");
    };
    assert_eq!(after_cursor, stale);
    assert!(earliest_serviceable > stale);

    let (repaired, repaired_cursor) = snapshot_of(&mut *driver, 4).await;
    assert_eq!(
        repaired.messages.len(),
        3,
        "the inbound message, Agent Status and permission reminder committed"
    );
    let reminder = assert_permission_reminder(&repaired.messages);
    assert!(fixture.model.requests()[0].messages.iter().any(|message| {
        matches!(message, rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
            if user.id == reminder.id)
    }));
    subscribe(&mut *driver, 5, repaired_cursor).await;

    let RuntimeClientResult::InboundAccepted {
        inbound_sequence, ..
    } = submit(&mut *driver, 6, "again").await
    else {
        panic!("accepted");
    };
    let events = receive_until(&mut *driver, repaired_cursor, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::InboundEnqueued { .. }))
    })
    .await;
    let RuntimeClientEvent::InboundEnqueued { sequence, .. } = events
        .last()
        .expect("the enqueue")
        .event
        .facts()
        .iter()
        .find(|fact| matches!(fact, RuntimeClientEvent::InboundEnqueued { .. }))
        .expect("original enqueue within complete native transition")
    else {
        unreachable!()
    };
    assert_eq!(*sequence, inbound_sequence);

    release.send_replace(true);
}

#[must_use]
fn conversation(factory: &dyn DriverFactory, scenario: &str) -> String {
    common::identity::child_conversation_id(&format!("{}-{scenario}", factory.name())).into_string()
}

async fn snapshot_of(
    driver: &mut dyn RuntimeClientProtocolDriver,
    id: u64,
) -> (RuntimeClientSnapshot, RuntimeClientCursor) {
    snapshot(driver, id).await
}
