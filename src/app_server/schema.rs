//! Deterministic Rust-produced wire examples for schema/client conformance.
/// Rust-derived public schema with App Server lossless numeric wire rules.
#[must_use]
pub fn protocol_schema() -> serde_json::Value {
    super::wire::protocol_schema()
}
use super::protocol::{
    APP_SERVER_PROTOCOL_VERSION, AttachmentTarget, ClientIdentity, DynamicTools, Failure,
    InitializeParams, JsonRpcVersion, Method, MethodResult, Notification, NotificationMethod,
    PresentationCapabilities, ProtocolMessage, Request, RequestId, Response, RpcError,
    ServerCapabilities, Success,
};

/// Rust-derived numeric descriptors emitted with the public schema artifacts.
#[must_use]
pub fn numeric_codec_assets() -> Vec<(&'static str, Vec<u8>)> {
    super::wire::numeric_codec_assets()
}

#[must_use]
#[allow(clippy::too_many_lines)]
/// Construct canonical wire fixtures without environment-dependent values.
/// # Panics
/// Panics if a constant fixture violates its native value constructor.
pub fn fixtures() -> Vec<ProtocolMessage> {
    use super::protocol::{
        MessageSearchHighlight, MessageSearchHit, SessionSearchMessagesParams,
        SessionSearchMessagesResult,
    };
    use super::thread_status::{ThreadActiveFlag, ThreadStatus, ThreadStatusEntry};
    const EXACT: u64 = 9_007_199_254_740_993;
    use crate::runtime::identity::ConversationId;
    use rustx_events::interaction::{
        ExactInteger, FiniteNumber, IntegerAnswer, NumberAnswer, QuestionnaireAnswer,
        QuestionnaireAnswerEntry, QuestionnaireResponse, QuestionnaireSubmission,
    };
    let target = AttachmentTarget {
        node_id: crate::local_runtime::session::SessionNodeId::new(
            "node_00000000-0000-7000-8000-000000000001",
        ),
        session_id: crate::local_runtime::session::SessionId::new(
            "ses_00000000-0000-7000-8000-000000000001",
        ),
        conversation_id: ConversationId::new("conv_00000000-0000-7000-8000-000000000001"),
        runtime_incarnation: serde_json::from_str("9007199254740993").expect("incarnation fixture"),
        attachment_id: crate::session_view::types::AttachmentId::new("attachment-fixture"),
    };
    let reading_cut = rustx_session::reading::ConversationReadCut {
        conversation_id: target.conversation_id.clone(),
        through: EXACT,
        journal: EXACT,
        transcript: EXACT,
        mutation_revision: EXACT,
        ledger_through: 0,
        surface_revision: rustx_session::working_set::SurfaceRevision::INITIAL,
        transcript_total: 0,
        pending_through: 0,
        pending_total: 0,
    };
    let reading_id = crate::observation::turn::ObservedTurnIdentity {
        conversation_id: target.conversation_id.clone(),
        attempt_id: Some(crate::runtime::identity::AttemptId::new("attempt-fixture")),
        attempt_id_source: None,
    };
    let status_target = target.clone();
    let mut view = crate::session_view::projection::LiveProjection::new(
        target.conversation_id.clone(),
        Vec::new(),
        crate::observation::capability_source::CapabilityView {
            revision: crate::runtime::identity::CapabilityRevision::new(0),
            tools: Vec::new(),
            available_tools: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
        },
        None,
    )
    .checkpoint_candidate()
    .expect("empty view");
    view.cursor = crate::session_view::ViewCursor::new(9_007_199_254_740_993);
    let mut fixtures = vec![
        ProtocolMessage::ServerMessage(super::protocol::ServerMessage::Request(super::protocol::ServerRequest {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("server-incarnation:host-1".into()),
            call: super::protocol::ServerRequestMethod::ToolCall(super::protocol::HostToolCall {
                thread_id:target.conversation_id.clone(),
                turn_id:crate::runtime::identity::AttemptId::new("native-attempt"),
                call_id:crate::runtime::identity::ToolCallId::new("native-call"),
                namespace:Some("business".into()),tool:"lookup".into(),arguments:serde_json::json!({"key":"invoice"}),
                upload_scope: Some(Box::new(super::host_upload::HostUploadScope {
                    callback_incarnation: "server-incarnation".into(),
                    connection_incarnation: "connection-fixture".into(),
                    subscription_incarnation: "subscription-fixture".into(),
                })),
            }),
        })),
        ProtocolMessage::ClientReply(super::protocol::ClientReply::Success(super::protocol::ClientSuccess {
            jsonrpc:JsonRpcVersion::V2,id:RequestId::String("server-incarnation:host-1".into()),
            result:serde_json::json!({"success":true,"contentItems":[{"type":"inputText","text":"invoice found"}]}),
        })),
        ProtocolMessage::ServerMessage(super::protocol::ServerMessage::Resolved {
            jsonrpc:JsonRpcVersion::V2,method:super::protocol::ServerResolvedMethod::Resolved,
            params:super::protocol::ServerRequestResolved {request_id:RequestId::String("server-incarnation:host-1".into()),thread_id:target.conversation_id.clone()},
        }),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("exact-node".into()),
            call: Method::SessionNode {
                session_id: target.session_id.clone(),
                node_id: crate::local_runtime::session::SessionNodeId::new(
                    "node_00000000-0000-7000-8000-000000000001",
                ),
            },
        })),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("exact-node".into()),
            result: MethodResult::Node {
                node: crate::local_runtime::session::observation::SessionNodeObservation {
                    id: crate::local_runtime::session::SessionNodeId::new(
                        "node_00000000-0000-7000-8000-000000000001",
                    ),
                    conversation_id: target.conversation_id.clone(),
                    ordinal: EXACT,
                    parent: None,
                    origin: crate::local_runtime::session::observation::SessionNodeOriginObservation::New,
                },
            },
        }))),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("manual-compaction-correlation".into()),
            call: Method::CompactContext {
                target: target.clone(),
                request_id: "550e8400-e29b-41d4-a716-446655440000"
                    .to_owned()
                    .try_into()
                    .expect("bounded UUID correlation"),
                instructions: None,
            },
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("create-with-initial-model".into()),
            call: Method::SessionCreate { input_references: None, dynamic_tools: DynamicTools::default(), settings: crate::local_runtime::session::SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: "/workspace".into(),
                    model: Some(crate::model::session::SessionModelConfig::of(
                        rustx_declarations::model::catalog::ModelRef::parse("provider/selected").unwrap(),
                    )),
                },
            },
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("create-with-native-default".into()),
            call: Method::SessionCreate { input_references: None, dynamic_tools: DynamicTools::default(), settings: crate::local_runtime::session::SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: "/workspace".into(),
                    model: None,
                },
            },
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("edit-session-inputs".into()),
            call: Method::SessionInputsWrite {
                resource_upload: None,
                plugin_edit: None,
                session_id: target.session_id.clone(),
                expected_revision: 2,
                session_config: Some(crate::local_runtime::session_inputs::SessionInputChange::Replace(
                    crate::local_runtime::session_inputs::SessionConfigContent("[agent]\ndescription='Session'\n".into()),
                )),
                session_resources: Some(crate::local_runtime::session_inputs::SessionInputChange::Clear),
            },
        })),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("edit-session-inputs".into()),
            result: MethodResult::SessionInputsWritten { revision: 3 },
        }))),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("explicit-initialization-retry".into()),
            call: Method::SessionRetryInitialization { session_id: target.session_id.clone(), node_id: None },
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("explicit-node-initialization-retry".into()),
            call: Method::SessionRetryInitialization {
                session_id: target.session_id.clone(),
                node_id: Some(crate::local_runtime::session::SessionNodeId::new("node_00000000-0000-7000-8000-000000000001")),
            },
        })),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("explicit-node-initialization-retry".into()),
            result: MethodResult::InitializationRetryAccepted {},
        }))),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("send-before-attachment".into()),
            call: Method::TurnStart {
                target: target.input_target(),
                input_id: "send-before-attachment".into(),
                content: vec![super::protocol::UserInputBlock::Text(rustx_transcript::message::content::TextBlock { text: "Hello".into() })],
            },
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("exact-session-summary".into()),
            call: Method::SessionSummary {
                session_id: target.session_id.clone(),
            },
        })),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("exact-session-summary".into()),
            result: MethodResult::SessionSummary {
                summary: crate::app_server::thread_status::SessionSummary { metadata: crate::local_runtime::session::SessionSummary {
                    ownership_generation: "1".into(),
                    id: target.session_id.clone(),
                    cwd: "/workspace".into(),
                    name: None,
                    generated_title: None,
                    preview: Some("Native first user message".into()),
                    updated_at: chrono::DateTime::from_timestamp(0, 0).expect("fixture date"),
                    has_branches: false,
                    active_node: crate::local_runtime::session::SessionNodeId::new(
                        "node_00000000-0000-7000-8000-000000000001",
                    ),
                },
                thread_id: target.conversation_id.clone(),
                thread_status: Some(crate::app_server::thread_status::ThreadStatusEntry {thread_id:target.conversation_id.clone(),status:crate::app_server::thread_status::ThreadStatus::Idle,revision:0,runtime_incarnation:Some(target.runtime_incarnation)}),
                },
            },
        }))),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(291),
            result: MethodResult::Diagnostics {
                snapshot: crate::app_server::host::ServerDiagnostics {
                    lifecycle: crate::app_server::host::ServerLifecycle::Accepting,
                    policy: crate::local_runtime::app_server_policy::AppServerPolicy::default(),
                    loaded: 0,
                    loading: 0,
                    unloading: 0,
                    active_roots: 0,
                    external_attachments: 0,
                    sessions: Vec::new(),
                    admission_refusals: std::collections::BTreeMap::default(),
                    unload_failures: 0,
                    shutdown_failures: 0,
                    shutdown_timeouts: 0,
                    transport: super::transport::resources::TransportResources::default()
                        .snapshot(),
                },
            },
        }))),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(291),
            call: Method::ServerDiagnostics {},
        })),
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("initialize-fixture".into()),
            call: Method::Initialize(InitializeParams {
                protocol_version: APP_SERVER_PROTOCOL_VERSION,
                client: ClientIdentity {
                    name: "fixture-client".into(),
                    version: "1".into(),
                },
                presentation: PresentationCapabilities::default(),
            }),
        })),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(7),
            result: MethodResult::Initialized {
                authority_id: "fixture-app-server-authority".into(),
                protocol_version: APP_SERVER_PROTOCOL_VERSION,
                capabilities: ServerCapabilities::default(),
            },
        }))),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("tool-without-execution".into()),
            result: MethodResult::TraceToolLocation { location: None },
        }))),
        ProtocolMessage::Response(Response::Failure(Failure {
            jsonrpc: JsonRpcVersion::V2,
            id: None,
            error: RpcError {
                code: -32700,
                message: "Parse error".into(),
                data: None,
            },
        })),
        ProtocolMessage::ClientReply(super::protocol::ClientReply::Success(super::protocol::ClientSuccess {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("server-incarnation:3".into()),
            result: serde_json::to_value(rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                response: QuestionnaireResponse::Submitted(QuestionnaireSubmission { answers: vec![
                    QuestionnaireAnswerEntry { question_index: 0, answer: QuestionnaireAnswer::Integer(IntegerAnswer { value: ExactInteger::new(9_007_199_254_740_993) }) },
                    QuestionnaireAnswerEntry { question_index: 1, answer: QuestionnaireAnswer::Number(NumberAnswer { value: FiniteNumber::try_new(1.25).expect("finite") }) },
                ] }),
            }).unwrap(),
        })),
        ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::View {
                registration_id: "registration_fixture".into(),
                target: target.clone(),
                view: std::sync::Arc::new(view.clone()),
            },
        }),
        ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::ViewDelta {
                registration_id: "registration_fixture".into(),
                target: target.clone(),
                delta: std::sync::Arc::new(crate::session_view::delta::ViewDelta {
                    base_cursor: crate::session_view::ViewCursor::new(EXACT - 1),
                    cursor: crate::session_view::ViewCursor::new(EXACT),
                    content: None,
                    collections: Some(crate::session_view::delta::CollectionsPatch::Patch {
                        remove: Vec::new(),
                        upsert: vec![crate::session_view::delta::CollectionFrontierPatch {
                            domain: "messages".into(),
                            revision: Some(EXACT),
                            total: Some(8),
                            loaded: Some(8),
                            next_offset: Some(crate::session_view::delta::OptionPatch::Clear),
                        }],
                    }),
                    read_cut: Some(crate::session_view::delta::ViewSourcesPatch::Patch {
                        through: Some(EXACT),
                        canonical_foreground: None,
                        live: None,
                        source_cut: None,
                        domain_revisions_remove: Vec::new(),
                        domain_revisions_upsert: [("attempt".to_owned(), EXACT)]
                            .into_iter()
                            .collect(),
                        collection_cuts_remove: Vec::new(),
                        collection_cuts_upsert: std::collections::BTreeMap::new(),
                    }),
                    snapshot: Some(crate::session_view::delta::ViewSnapshotPatch {
                        messages: Some(
                            crate::session_view::delta::MessagesPatch::ShiftFromTranscript {
                                drop: 1,
                                take: 1,
                            },
                        ),
                        transcript: Some(crate::session_view::delta::TranscriptPatch {
                            source_cut: Some(
                                crate::session_view::delta::SourceCutPatch::SameAsReadCut,
                            ),
                            content: Some(
                                crate::session_view::delta::TranscriptContentPatch::ShiftFromDescriptors {
                                    drop: 1,
                                    start: 7,
                                },
                            ),
                            ..Default::default()
                        }),
                        attempt: Some(crate::session_view::delta::AttemptPatch::Patch {
                            attempt_id: None,
                            attempt_id_source: None,
                            phase: None,
                            turn: Some(1),
                            last_usage: None,
                            in_flight: Some(crate::session_view::delta::InFlightPatch::Patch {
                                request_id: None,
                                message_id: None,
                                blocks: Some(
                                    crate::session_view::delta::InFlightBlocksPatch::Patch {
                                        keep: 1,
                                        updates: vec![
                                            crate::session_view::delta::InFlightBlockUpdate {
                                                index: 0,
                                                patch: crate::session_view::delta::InFlightBlockPatch::TextAppend {
                                                    block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
                                                    append: "world".into(),
                                                },
                                            },
                                        ],
                                        append: Vec::new(),
                                    },
                                ),
                            }),
                            foreground: None,
                            model: None,
                            execution_settings: None,
                        }),
                        ..Default::default()
                    }),
                }),
            },
        }),
        ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::SummaryInvalidated {
                session_id: target.session_id.clone(),
                catalog_changed: false,
            },
        }),
        ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::SummaryInvalidated {
                session_id: target.session_id.clone(),
                catalog_changed: true,
            },
        }),
        ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::Closed {
                target: target.clone(),
            },
        }),
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("read".into()),
            result: MethodResult::Session {
                idle_history_generation: Some("1".into()),
                session: crate::local_runtime::session::SessionSnapshot {
                    id: crate::local_runtime::session::SessionId::new(
                        "ses_00000000-0000-7000-8000-000000000001",
                    ),
                    name: None,
                    generated_title: None,
                    created_at: chrono::DateTime::from_timestamp(0, 0).expect("epoch"),
                    updated_at: chrono::DateTime::from_timestamp(1, 0).expect("epoch"),
                    active_node: crate::local_runtime::session::SessionNodeId::new(
                        "node_00000000-0000-7000-8000-000000000001",
                    ),
                    active_conversation_id: ConversationId::new(
                        "conv_00000000-0000-7000-8000-000000000001",
                    ),
                    node_count: 1,
                },
            },
        }))),
    ];
    fixtures.push(
        serde_json::from_value(serde_json::json!({
            "jsonrpc": "2.0", "id": "trace-tool-summary", "result": {
                "type": "trace", "refreshed": 0, "page": { "records": [{
                    "id": "trace:7", "position": "trace:7", "fields": [], "collections": [],
                    "location": { "attempt_id": "attempt-a", "step_id": "1" },
                    "kind": "tool", "state": "completed",
                    "timing": { "started_at": "2026-09-15T00:00:00Z" },
                    "preview": { "text": "bounded result", "truncated": true },
                    "request": null,
                    "tool": { "call_id": "reused-call", "tool_id": "tool-bash", "name": "bash", "fields": [],
                        "arguments": { "text": "{\"command\":\"bounded input", "truncated": true },
                        "started": true, "outcome": "success", "detail": null },
                    "calls": [], "attachments": [], "has_detail": true, "truncated": false
                }], "next_cursor": null }
            }
        }))
        .expect("bounded Tool protocol fixture"),
    );
    let job = rustx_transcript::tools::background::JobSnapshot {
        id: crate::runtime::identity::JobId::FIRST,
        owner_agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
        kind: "bash".into(),
        label: "Run checks".into(),
        status: rustx_transcript::tools::background::JobStatus::Running,
        started_at: chrono::DateTime::from_timestamp(1, 0),
        finished_at: None,
        exit_code: None,
        signal: None,
        full_output_path: None,
        detail: None,
    };
    let tool_locator = crate::session_view::trace::TraceToolLocator {
        occurrence: crate::observation::tool::ViewToolOccurrence {
            locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                message_id: crate::runtime::identity::MessageId::new("assistant-fixture"),
            },
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(2),
        },
        call_id: Some(crate::runtime::identity::ToolCallId::new("call-fixture")),
        tool_id: Some(crate::runtime::identity::ToolId::new("tool-bash")),
    };
    for call in vec![
        Method::ArtifactRead {
            continuation: None,
            target: target.clone(),
            artifact_id: crate::runtime::identity::ArtifactId::new("artifact_1"),
        },
        Method::SessionUploadStatus {
            target: target.clone(),
            operation_id: "0".repeat(32),
        },
        Method::SessionUploadPrepare {
            operation_id: "0".repeat(32),
            target: target.clone(),
            files: vec![crate::local_runtime::session::uploads::UploadMetadata {
                name: "hello.txt".into(),
                size: 2,
            }],
        },
        Method::SessionSubscribe {
            target: target.clone(),
            after_cursor: crate::session_view::ViewCursor::new(EXACT),
        },
        Method::Trace {
            records: Vec::new(),
            target: target.clone(),
            before: Some(
                serde_json::from_str("\"trace:9007199254740993\"").expect("Trace cursor fixture"),
            ),
            limit: 32,
        },
        Method::FsReadToolFile {
            target: target.clone(),
            agent_id: None,
            occurrence: crate::observation::tool::ViewToolOccurrence {
                locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
                    message_id: crate::runtime::identity::MessageId::new("assistant-fixture"),
                },
                block_index: rustx_transcript::message::types::ContentBlockIndex::new(2),
            },
            child_sequence: Some(3),
            path: "/tmp/preview.docx".into(),
            office_pdf: true,
            offset: 0,
            max_bytes: rustx_execution_protocol::MAX_OFFICE_PREVIEW_CHUNK_BYTES,
            expected_revision: None,
        },
        Method::TraceLocateTool {
            target: target.clone(),
            locator: tool_locator.clone(),
        },
        Method::SessionTraceHistoryLocateTool {
            session_id: target.session_id.clone(),
            node_id: crate::runtime::identity::SessionNodeId::new(
                "node_01942a9d-1800-7000-8000-000000000002",
            ),
            locator: tool_locator.clone(),
        },
        Method::AgentTraceLocateTool {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            locator: tool_locator,
        },
        Method::SessionHistory {
            statistics: false,
            session_id: target.session_id.clone(),
            node_id: None,
            at: rustx_session::reading::ConversationWindowAt::Older {
                cut: None,
                before: rustx_transcript::durable::canonical::TranscriptCursor::new(EXACT),
            },
            limit: 32,
        },
        Method::SessionHistory {
            statistics: false,
            session_id: target.session_id.clone(),
            node_id: None,
            at: rustx_session::reading::ConversationWindowAt::Message {
                id: crate::runtime::identity::MessageId::new("source-message-fixture"),
                cut: None,
            },
            limit: 32,
        },
        Method::ModelSet {
            target: target.clone(),
            config: Box::new(crate::model::session::SessionModelConfig::of(
                rustx_declarations::model::catalog::ModelRef::parse("local/replacement").unwrap(),
            )),
            recover_unavailable_auxiliary: Some(true),
        },
        Method::ModelSelect {
            target: target.clone(),
            choice: crate::model::session::CatalogModelSelection {
                binding_revision: EXACT,
                model_position: 0,
                profile_position: None,
            },
        },
        Method::ConversationTurns {
            session_id: target.session_id.clone(),
            node_id: None,
            offset: Some(64),
            limit: 32,
        },
        Method::ConversationChanges {
            target: target.clone(),
            offset: 0,
            attempt_id: crate::runtime::identity::AttemptId::new("attempt-fixture"),
        },
        Method::ConversationChangeDiff {
            target: target.clone(),
            attempt_id: crate::runtime::identity::AttemptId::new("attempt-fixture"),
            index: 0,
        },
        Method::SessionForkReceipt {
            correlation: "d18e994c-ec7c-4918-b6ed-fe7ad0340c91".into(),
            session_id: target.session_id.clone(),
        },
        Method::SessionFork {
            numbered_title: false,
            correlation: "d18e994c-ec7c-4918-b6ed-fe7ad0340c91".into(),
            session_id: target.session_id.clone(),
            node_id: None,
            surface_revision: rustx_session::working_set::SurfaceRevision::new(EXACT),
            boundary: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: 128,
            },
            side: crate::local_runtime::session::LineageSide::Before,
        },
        Method::SessionBranchReceipt {
            session_id: target.session_id.clone(),
            correlation: "retry-1".into(),
        },
        Method::SessionSubmitBranch {
            target: target.input_target(),
            ownership_generation: "1".into(),
            surface_revision: None,
            correlation: "retry-1".into(),
            replacement: Some("Revised".into()),
            boundary: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: 128,
            },
        },
        Method::SessionMessageVersions {
            session_id: target.session_id.clone(),
            node_id: crate::runtime::identity::SessionNodeId::new(
                "node_01942a9d-1800-7000-8000-000000000002",
            ),
            offset: 0,
            limit: 32,
        },
        Method::InboundEdit {
            target: target.clone(),
            edit_id: "01942a9d-1800-7000-8000-000000000008".into(),
            expected: rustx_session::PendingInboundRef {
                sequence: crate::runtime::inbound::InboundSequence::new(EXACT),
                revision: EXACT,
            },
            text: "edited pending input".into(),
        },
        Method::InboundRemove {
            target: target.clone(),
            expected: rustx_session::PendingInboundRef {
                sequence: crate::runtime::inbound::InboundSequence::new(EXACT),
                revision: EXACT,
            },
        },
        Method::InboundSteer {
            target: target.clone(),
            expected_turn_id: crate::runtime::identity::AttemptId::new("attempt-fixture"),
            scope: rustx_session::PendingSteerScope::Row {
                expected: rustx_session::PendingInboundRef {
                    sequence: crate::runtime::inbound::InboundSequence::new(EXACT),
                    revision: EXACT,
                },
            },
        },
        Method::InboundSteer {
            target: target.clone(),
            expected_turn_id: crate::runtime::identity::AttemptId::new("attempt-fixture"),
            scope: rustx_session::PendingSteerScope::All {
                through: crate::runtime::inbound::InboundSequence::new(EXACT),
            },
        },
        Method::SupervisedJobs {
            target: target.clone(),
            offset: 0,
        },
        Method::JobOutput {
            target: target.clone(),
            job_id: job.id,
            wait: true,
            timeout_seconds: Some(rustx_execution_protocol::Seconds::from_millis(u64::MAX)),
        },
        Method::JobKill {
            target: target.clone(),
            job_id: job.id,
            reason: Some("Stop checks".into()),
        },
        Method::AgentStatistics {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
        },
        Method::AgentTrace {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            before: None,
            limit: 32,
            records: Vec::new(),
        },
        Method::AgentTraceDetail {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            record_id: "trace:1".into(),
        },
        Method::AgentTranscript {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            at: rustx_session::reading::ConversationWindowAt::Older {
                before: rustx_transcript::durable::canonical::TranscriptCursor::new(EXACT),
                cut: None,
            },
            limit: 32,
        },
        Method::AgentTurns {
            target: target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            offset: None,
            limit: 32,
        },
        Method::Goal {
            target: target.clone(),
            control: rustx_events::goal_lifecycle::GoalControl::Mutate {
                expected: rustx_transcript::goal::GoalRef {
                    id: "goal-fixture".into(),
                    revision: EXACT,
                },
                mutation: rustx_events::goal_lifecycle::GoalMutation::Block {
                    reason: "Waiting for input".into(),
                },
            },
        },
    ] {
        fixtures.push(ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("exact-u64".into()),
            call,
        })));
    }
    for result in [
        MethodResult::UploadPrepared {
            transfer: super::upload_transfer::UploadDescriptor {
                path: format!("/session-upload/{}", "a".repeat(43)),
                loopback_port: None,
                expires_in_seconds: 60,
            },
        },
        MethodResult::UploadStatus {
            outcome: crate::local_runtime::session::uploads::UploadOutcome::Absent,
        },
        MethodResult::UploadStatus {
            outcome: crate::local_runtime::session::uploads::UploadOutcome::Unresolved,
        },
        MethodResult::UploadStatus {
            outcome: crate::local_runtime::session::uploads::UploadOutcome::Failed,
        },
        MethodResult::UploadStatus {
            outcome: crate::local_runtime::session::uploads::UploadOutcome::Ready {
                files: Vec::new(),
            },
        },
        MethodResult::SessionFileBytes {
            file: rustx_transcript::tools::session_files::SessionFileReference {
                snapshot: None,
                scope: rustx_transcript::tools::session_files::SessionFileScope {
                    conversation_id: target.conversation_id.clone(),
                    device: "1".into(),
                    inode: "2".into(),
                },
                path: "报告 file.md".into(),
                name: "报告 file.md".into(),
                description: Some("Report".into()),
                mime_type: "text/markdown".into(),
            },
            data: "IyBSZXBvcnQK".into(),
        },
        MethodResult::SupervisedJobs {
            jobs: vec![job.clone()],
            next_offset: None,
        },
        MethodResult::JobOutput {
            result: Box::new(rustx_transcript::tools::background::JobOutput {
                job: job.clone(),
                output: "live output".into(),
                truncated: false,
                timed_out: true,
                full_output_path: None,
                full_output_error: None,
            }),
        },
        MethodResult::JobKill {
            result: Box::new(rustx_transcript::tools::background::JobKill {
                job: rustx_transcript::tools::background::JobSnapshot {
                    status: rustx_transcript::tools::background::JobStatus::Cancelled,
                    finished_at: chrono::DateTime::from_timestamp(2, 0),
                    ..job
                },
                outcome: rustx_transcript::tools::background::JobKillOutcome::Stopped,
            }),
        },
        MethodResult::DomainPage {
            page: crate::session_view::checkpoint::CheckpointPage {
                collections: Vec::new(),

                read_cut: crate::observation::cut::ViewSources {
                    canonical_foreground: None,
                    collection_cuts: crate::observation::metadata::MetadataFragment::default(),
                    conversation_id: target.conversation_id.clone(),
                    activation_id: None,
                    live: None,
                    through: EXACT,
                    source_cut: None,
                    domain_revisions: crate::observation::metadata::MetadataFragment::default(),
                },
                domain: "jobs".into(),
                total: 0,
                items: Vec::new(),
                next_offset: None,
            },
        },
        MethodResult::AgentStatistics {
            metrics: crate::observation::statistics::AgentStatistics::default(),
        },
        MethodResult::InboundMutation {
            outcome: rustx_session::PendingMutationOutcome::Conflict,
        },
        MethodResult::ConfigurationReceipt {
            scope: "session-fixture".into(),
            version: EXACT,
        },
        MethodResult::ConversationTurns {
            page: crate::observation::turn::ObservedTurnPage {
                cut: reading_cut,
                total: 1,
                offset: 0,
                turns: vec![crate::observation::turn::ObservedTurn {
                    id: reading_id,
                    ordinal: 1,
                    cursor: Some(rustx_transcript::durable::canonical::TranscriptCursor::new(
                        EXACT,
                    )),
                    prompt: "Native prompt".into(),
                    response: "Native response".into(),
                }],
            },
        },
        MethodResult::SessionHistory {
            conversation_id: target.conversation_id.clone(),
            window: crate::session_view::snapshot::ConversationWindow {
                occupancy: None,
                statuses: Vec::new(),
                cut: rustx_session::reading::ConversationReadCut {
                    conversation_id: target.conversation_id.clone(),
                    through: 0,
                    journal: 0,
                    transcript: 0,
                    mutation_revision: 0,
                    ledger_through: 0,
                    surface_revision: rustx_session::working_set::SurfaceRevision::INITIAL,
                    transcript_total: 0,
                    pending_through: 0,
                    pending_total: 0,
                },
                newer_cursor: None,
                target: None,
                target_cursor: None,
                page: crate::observation::transcript::ViewTranscriptPage {
                    model_recovery: None,
                    source_cut: None,
                    content: Vec::new().into(),
                    collections: Vec::new().into(),
                    deferred_entries: Vec::new().into(),
                    inherited_through: Some(
                        crate::observation::transcript::ViewTranscriptCursor::new(0),
                    ),
                    entries: Vec::new().into(),
                    next_cursor: None,
                    statistics: None,
                },
            },
        },
        MethodResult::InboundAccepted {
            message_id: crate::runtime::identity::MessageId::new("message-fixture"),
            inbound_sequence: crate::runtime::inbound::InboundSequence::new(EXACT),
        },
    ] {
        fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
            Success {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::String("exact-u64".into()),
                result,
            },
        ))));
    }
    fixtures.push(ProtocolMessage::Response(Response::Failure(Failure {
        jsonrpc: JsonRpcVersion::V2,
        id: Some(RequestId::String("job-publication-failed".into())),
        error: RpcError {
            code: -32000,
            message: "Job terminal publication was abandoned".into(),
            data: Some(super::protocol::ErrorData::JobPublicationAbandoned {
                job_id: "1000".into(),
            }),
        },
    })));
    let run = rustx_transcript::runtime::workflow::WorkflowRunId {
        conversation_id: target.conversation_id.clone(),
        origin: (crate::runtime::identity::AttemptId::new("attempt-fixture")).into(),
        invocation: EXACT,
    };
    fixtures.push(ProtocolMessage::Response(Response::Failure(Failure {
        jsonrpc: JsonRpcVersion::V2,
        id: Some(RequestId::String("stale-settings".into())),
        error: RpcError {
            code: -32000,
            message: "Stale settings".into(),
            data: Some(super::protocol::ErrorData::StaleSettings {
                expected: EXACT,
                actual: EXACT + 1,
            }),
        },
    })));
    view.snapshot.workflows = crate::runtime::workflow::read_model::WorkflowSnapshot {
        revision: crate::runtime::workflow::read_model::WorkflowRevision(EXACT),
        runs: vec![crate::runtime::workflow::read_model::WorkflowRunView {
            deadline: None,
            id: run.clone(),
            workflow_id: rustx_transcript::runtime::workflow::WorkflowId::parse("workflow-fixture")
                .expect("workflow fixture"),
            program_digest: "digest-fixture".into(),
            resource_revision: crate::runtime::identity::RuntimeResourceRevision::new(EXACT),
            tool_call_id: Some(crate::runtime::identity::ToolCallId::new("call-fixture")),
            state: crate::runtime::workflow::read_model::WorkflowState::Running,
            instances: Vec::new(),
            omitted_instances: 0,
            steps_consumed: 1,
            steps_max: 10,
            agents_consumed: 0,
            model_calls_consumed: 0,
        }],
        omitted_runs: 0,
    };
    fixtures.push(ProtocolMessage::Notification(Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::View {
            registration_id: "registration_fixture".into(),
            target,
            view: std::sync::Arc::new(view),
        },
    }));
    for data in [
        super::protocol::ErrorData::SessionFileRead {
            reason: rustx_transcript::tools::session_files::SessionFileReadFailure::Unavailable,
        },
        super::protocol::ErrorData::UnknownAgent {
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
        },
        super::protocol::ErrorData::AgentHistoryUnavailable {
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
        },
        super::protocol::ErrorData::ResidencyCapacity,
        super::protocol::ErrorData::AttachmentCapacity,
        super::protocol::ErrorData::RequestCapacity,
        super::protocol::ErrorData::ServerDraining,
        super::protocol::ErrorData::SteerUnavailable,
    ] {
        fixtures.push(ProtocolMessage::Response(Response::Failure(Failure {
            jsonrpc: JsonRpcVersion::V2,
            id: Some(RequestId::Integer(291)),
            error: RpcError {
                code: -32000,
                message: "Operation rejected".into(),
                data: Some(data),
            },
        })));
    }
    fixtures.push(ProtocolMessage::Request(Box::new(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::String("archive-fixture".into()),
        call: Method::SessionExportPrepare {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
        },
    })));
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("archive-fixture".into()),
            result: MethodResult::SessionArchive {
                download: super::archive_download::ArchiveDownloadDescriptor {
                    path: format!("/session-archive/{}", "a".repeat(43)),
                    filename: "rustx-session-fixture.zip".into(),
                    expires_in_seconds: 60,
                    loopback_port: None,
                },
            },
        },
    ))));
    for reason in [
        crate::session_archive::SessionArchivePrepareError::DescendantUnavailable,
        crate::session_archive::SessionArchivePrepareError::ArtifactUnavailable,
    ] {
        fixtures.push(ProtocolMessage::Response(Response::Failure(Failure {
            jsonrpc: JsonRpcVersion::V2,
            id: Some(RequestId::String("archive-failure-fixture".into())),
            error: RpcError {
                code: -32000,
                message: reason.to_string(),
                data: Some(super::protocol::ErrorData::ArchivePreparationFailed { reason }),
            },
        })));
    }
    let statuses = [
        ThreadStatus::NotLoaded,
        ThreadStatus::Idle,
        ThreadStatus::SystemError,
        ThreadStatus::Active {
            active_flags: vec![
                ThreadActiveFlag::WaitingOnApproval,
                ThreadActiveFlag::WaitingOnUserInput,
            ],
        },
    ];
    for status in statuses {
        fixtures.push(ProtocolMessage::Notification(Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::ThreadStatusChanged(ThreadStatusEntry {
                thread_id: status_target.conversation_id.clone(),
                status,
                revision: EXACT,
                runtime_incarnation: Some(status_target.runtime_incarnation),
            }),
        }));
    }
    fixtures.push(ProtocolMessage::Notification(Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::ThreadStatusResyncRequired {},
    }));
    fixtures.push(ProtocolMessage::Request(Box::new(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::String("loaded-threads".into()),
        call: Method::ThreadLoadedList {
            offset: 0,
            limit: 64,
        },
    })));
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("loaded-threads".into()),
            result: MethodResult::LoadedThreads {
                data: vec![ThreadStatusEntry {
                    thread_id: status_target.conversation_id.clone(),
                    status: ThreadStatus::Idle,
                    revision: EXACT,
                    runtime_incarnation: Some(status_target.runtime_incarnation),
                }],
                next_offset: None,
            },
        },
    ))));
    let provider_id = RequestId::String("thread-provider".into());
    fixtures.push(ProtocolMessage::Request(Box::new(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: provider_id.clone(),
        call: Method::ThreadToolsProvide {
            thread_id: status_target.conversation_id.clone(),
            runtime_incarnation: status_target.runtime_incarnation,
            enabled: true,
        },
    })));
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: provider_id,
            result: MethodResult::ThreadToolsProvided {},
        },
    ))));
    let statuses_id = RequestId::String("thread-statuses".into());
    fixtures.push(ProtocolMessage::Request(Box::new(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: statuses_id.clone(),
        call: Method::ThreadStatusRead {
            thread_ids: vec![
                status_target.conversation_id.clone(),
                ConversationId::new("conv_00000000-0000-7000-8000-000000000002"),
            ],
        },
    })));
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: statuses_id,
            result: MethodResult::ThreadStatuses {
                data: vec![
                    Some(ThreadStatusEntry {
                        thread_id: status_target.conversation_id.clone(),
                        status: ThreadStatus::Idle,
                        revision: EXACT,
                        runtime_incarnation: Some(status_target.runtime_incarnation),
                    }),
                    None,
                ],
            },
        },
    ))));
    let search_id = RequestId::String("search-messages".into());
    fixtures.push(ProtocolMessage::Request(Box::new(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: search_id.clone(),
        call: Method::SessionSearchMessages(SessionSearchMessagesParams {
            query: "中文".into(),
            include_tools: true,
            limit: Some(1),
            cursor: None,
        }),
    })));
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: search_id,
            result: MethodResult::SessionSearchMessages(SessionSearchMessagesResult {
                hits: vec![MessageSearchHit {
                    session_id: status_target.session_id.clone(),
                    source_conversation_id: status_target.conversation_id.clone(),
                    message_id: crate::runtime::identity::MessageId::new("tool-fixture"),
                    ordinal: EXACT,
                    node_id: crate::runtime::identity::SessionNodeId::new(
                        "node_00000000-0000-7000-8000-000000000001",
                    ),
                    conversation_id: status_target.conversation_id.clone(),
                    anchor_message_id: crate::runtime::identity::MessageId::new(
                        "assistant-fixture",
                    ),
                    tool_occurrence: Some(2),
                    role: crate::runtime::recall::SearchMessageRole::Tool,
                    timestamp: 1_700_000_000_000,
                    title: "Search".into(),
                    workspace: "/workspace".into(),
                    snippet: "😀中文".into(),
                    highlights: vec![MessageSearchHighlight { start: 2, end: 4 }],
                }],
                next_cursor: None,
                indexing: false,
            }),
        },
    ))));
    workflow_fixtures(&mut fixtures);
    schedule_fixtures(&mut fixtures);
    reasoning_order_fixtures(&mut fixtures);
    environment_fixtures(&mut fixtures);
    fixtures
}

fn reasoning_order_fixtures(fixtures: &mut Vec<ProtocolMessage>) {
    use crate::local_runtime::configuration::settings::{
        ConfigMutation, SourceMutation, SourceTarget,
    };
    for order in [None, Some(vec!["z-low", "a-high"])] {
        let mut model: crate::model::authoring::Model = serde_json::from_value(serde_json::json!({
            "provider": "fixture", "id": "wire-model",
            "context_window": 128_000, "max_output_tokens": 4096,
            "capabilities": {"input_modalities": ["text"], "output_modalities": ["text"]},
            "default_profile": "a-high", "profiles": {"a-high": {}, "z-low": {}}
        }))
        .expect("typed Model fixture");
        model.reasoning_profile_order = order.map(|ids| {
            ids.into_iter()
                .map(rustx_declarations::model::catalog::ModelProfileId::new)
                .collect()
        });
        fixtures.push(ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(
                if model.reasoning_profile_order.is_some() {
                    "ordered-model"
                } else {
                    "unconfigured-model"
                }
                .into(),
            ),
            call: Method::SourcesWrite {
                execution_session: None,
                target: SourceTarget::User,
                expected_revision: "source-cut".into(),
                mutation: SourceMutation::Config {
                    mutation: ConfigMutation::Model {
                        id: "fixture/model".into(),
                        authored: Some(model),
                    },
                },
            },
        })));
    }
}

#[allow(clippy::too_many_lines)]
fn workflow_fixtures(fixtures: &mut Vec<ProtocolMessage>) {
    use crate::local_runtime::configuration::settings::{SourceMutation, SourceTarget};
    use crate::local_runtime::workflow_authoring::{
        WorkflowCheckReport, WorkflowDependencies, WorkflowDiagnostic, WorkflowEdit,
        WorkflowFileSummary, WorkflowLibrary, WorkflowSource, WorkflowStructure,
        WorkflowVocabulary,
    };
    use crate::workflow_file::WorkflowFileDocument;
    use sha2::Digest;
    use {
        crate::runtime::workflow::WorkflowProgram, rustx_transcript::runtime::workflow::WorkflowId,
    };
    const EXAMPLES: [(&str, &str); 7] = [
        (
            "typed_agent",
            include_str!(
                "../../examples/local-runtime/workflow-templates/.agents/workflows/typed_agent.yaml"
            ),
        ),
        (
            "parallel_checks",
            include_str!(
                "../../examples/local-runtime/workflow-templates/.agents/workflows/parallel_checks.yaml"
            ),
        ),
        (
            "human_plan",
            include_str!(
                "../../examples/local-runtime/workflow-templates/.agents/workflows/human_plan.yaml"
            ),
        ),
        (
            "parallel_review",
            include_str!("../../examples/local-runtime/.agents/workflows/parallel_review.yaml"),
        ),
        (
            "implement_and_review",
            include_str!(
                "../../examples/local-runtime/.agents/workflows/implement_and_review.yaml"
            ),
        ),
        (
            "model_text",
            include_str!(
                "../../examples/local-runtime/workflow-templates/.agents/workflows/model_text.yaml"
            ),
        ),
        (
            "model_json",
            include_str!(
                "../../examples/local-runtime/workflow-templates/.agents/workflows/model_json.yaml"
            ),
        ),
    ];
    let directory = std::path::PathBuf::from("/workspace/fixture/.agents/workflows");
    let target = SourceTarget::Workspace {
        directory: "/workspace/fixture".into(),
    };
    let success = |id: &str, result: MethodResult| {
        ProtocolMessage::Response(Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(id.into()),
            result,
        })))
    };
    let request = |id: &str, call: Method| {
        ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(id.into()),
            call,
        }))
    };
    let examples: Vec<_> = EXAMPLES
        .iter()
        .map(|(name, yaml)| {
            let definition: WorkflowFileDocument =
                serde_yaml_ng::from_str(yaml).expect("native example parses");
            let revision = format!("sha256:{:x}", sha2::Sha256::digest(yaml.as_bytes()));
            (
                WorkflowId::parse(name).expect("example identity"),
                definition,
                revision,
                yaml.len(),
            )
        })
        .collect();
    fixtures.push(request(
        "workflow-list",
        Method::WorkflowList {
            target: target.clone(),
        },
    ));
    fixtures.push(request(
        "workflow-model-choices",
        Method::WorkflowModelChoices {
            target: target.clone(),
            query: crate::local_runtime::workflow_authoring::WorkflowModelChoicesQuery::Models {
                offset: 0,
            },
            expected_revision: None,
        },
    ));
    fixtures.push(success(
        "workflow-model-choices",
        MethodResult::WorkflowModelChoices {
            choices: crate::local_runtime::workflow_authoring::WorkflowModelChoices::Models {
                revision: "source-model-cut".into(),
                models: vec![
                    rustx_declarations::model::catalog::ModelRef::parse("fixture/model")
                        .expect("model fixture"),
                ],
                next_offset: None,
            },
        },
    ));
    fixtures.push(request(
        "workflow-tool-catalog",
        Method::WorkflowToolCatalog {
            execution_session: None,
            target: target.clone(),
            source: Some("github".into()),
            cursor: None,
            refresh: false,
            expected_scope: Some(crate::runtime::resources::SourceScope::User),
        },
    ));
    fixtures.push(success(
        "workflow-tool-catalog",
        MethodResult::WorkflowToolCatalog {
            catalog: crate::local_runtime::workflow_tools::WorkflowToolCatalog {
                next: None,
                sources: vec![crate::local_runtime::workflow_tools::WorkflowToolSource {
                    source_id: "github".into(),
                    kind: crate::local_runtime::workflow_tools::WorkflowToolSourceKind::Mcp,
                    scope: crate::runtime::resources::SourceScope::User,
                    state: crate::local_runtime::workflow_tools::WorkflowToolSourceState::Listed,
                    capabilities: Some(crate::tools::mcp::McpNegotiatedCapabilities { tools: true, resources: false }),
                    server: None,
                    tools: vec![crate::runtime::workflow::WorkflowToolChoice {
                        name: "search_issues".into(),
                        description: "Search issues.".into(),
                        title: None,
                        icons: Vec::new(),
                        input_schema: serde_json::json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}).into(),
                        result: crate::runtime::workflow::WorkflowToolResult::Text {},
                    }],
                }],
            },
        },
    ));
    fixtures.push(success(
        "workflow-list",
        MethodResult::WorkflowLibrary {
            library: WorkflowLibrary {
                target: target.clone(),
                directory: directory.clone(),
                absent_revision: "missing".into(),
                files: examples
                    .iter()
                    .map(|(id, definition, revision, length)| WorkflowFileSummary {
                        exposure: Some(
                            rustx_declarations::capabilities::selection::ToolExposure::Direct,
                        ),
                        file_name: format!("{id}.yaml"),
                        id: Some(id.clone()),
                        relative_path: format!(".agents/workflows/{id}.yaml"),
                        revision: revision.clone(),
                        byte_length: *length as u64,
                        modified_ms: Some(1_790_000_000_000),
                        description: Some(definition.description.clone()),
                        display: None,
                        nodes: Some(definition.block.nodes.len()),
                        diagnostic: None,
                        shadows_global: false,
                    })
                    .collect(),
                diagnostic: None,
            },
        },
    ));
    for (id, definition, revision, _) in &examples {
        use base64::Engine;
        let document_bytes =
            super::wire::workflow_document_to_bytes(definition).expect("document fixture");
        fixtures.push(success(
            &format!("workflow-document-{id}"),
            MethodResult::WorkflowDocumentChunk {
                chunk: super::workflow_documents::WorkflowDocumentChunk {
                    offset: 0,
                    data: base64::engine::general_purpose::STANDARD.encode(document_bytes),
                    next_offset: None,
                },
            },
        ));
        fixtures.push(success(
            &format!("workflow-source-{id}"),
            MethodResult::WorkflowSource {
                source: Box::new(WorkflowSource {
                    target: target.clone(),
                    id: id.clone(),
                    path: directory.join(format!("{id}.yaml")),
                    relative_path: format!(".agents/workflows/{id}.yaml"),
                    revision: revision.clone(),
                    present: true,
                    modified_ms: Some(1_790_000_000_000),
                    document: Some(Box::new(document_reference(definition))),
                    diagnostic: None,
                    vocabulary: WorkflowVocabulary {
                        resources: None,
                        agent_nodes: Vec::new(),
                        profiles: vec![
                            rustx_events::runtime::subagent::SubagentName::parse("reviewer")
                                .expect("profile fixture"),
                        ],
                        builtin_tools: crate::runtime::workflow::selectable_builtin_tools(),
                    },
                }),
            },
        ));
    }
    let (id, definition, revision, _) = &examples[3];
    let program = WorkflowProgram::compile(id.clone(), definition.definition.clone())
        .expect("example compiles");
    fixtures.push(request(
        "workflow-check",
        Method::WorkflowCheck {
            target: target.clone(),
            id: id.clone(),
            document: Box::new(document_reference(definition)),
            context: None,
            explain: true,
        },
    ));
    fixtures.push(request(
        "workflow-analysis",
        Method::WorkflowAnalyze {
            target: target.clone(),
            id: id.clone(),
            document: Box::new(document_reference(definition)),
            generation: "7".into(),
            query: None,
        },
    ));
    fixtures.push(success(
        "workflow-analysis",
        MethodResult::WorkflowAnalysis {
            report: Box::new(
                crate::local_runtime::workflow_authoring::WorkflowAnalysisReport {
                    target: target.clone(),
                    id: id.clone(),
                    candidate_revision: format!(
                        "sha256:{:x}",
                        sha2::Sha256::digest(definition.canonical_bytes().expect("file candidate"))
                    ),
                    generation: "7".into(),
                    query: None,
                    analysis: crate::runtime::workflow::authoring::analyze(
                        &definition.definition,
                        None,
                        &std::collections::BTreeSet::default(),
                    )
                    .expect("bounded candidate"),
                    presentation: Vec::new(),
                },
            ),
        },
    ));
    let (incomplete_id, incomplete_base, _, _) = &examples[5];
    let mut incomplete = incomplete_base.clone();
    let crate::runtime::workflow::WorkflowNodeDefinition::Model { output, .. } = incomplete
        .block
        .nodes
        .get_mut("rewrite")
        .expect("Model fixture")
    else {
        unreachable!()
    };
    *output = crate::runtime::workflow::WorkflowModelOutput::JsonSchema {
        schema: serde_json::json!({}),
    };
    fixtures.push(request(
        "workflow-analysis-incomplete",
        Method::WorkflowAnalyze {
            target: target.clone(),
            id: incomplete_id.clone(),
            document: Box::new(document_reference(&incomplete)),
            generation: "8".into(),
            query: None,
        },
    ));
    fixtures.push(success(
        "workflow-analysis-incomplete",
        MethodResult::WorkflowAnalysis {
            report: Box::new(
                crate::local_runtime::workflow_authoring::WorkflowAnalysisReport {
                    target: target.clone(),
                    id: incomplete_id.clone(),
                    generation: "8".into(),
                    query: None,
                    candidate_revision: format!(
                        "sha256:{:x}",
                        sha2::Sha256::digest(
                            incomplete
                                .canonical_bytes()
                                .expect("incomplete file candidate")
                        )
                    ),
                    analysis: crate::runtime::workflow::authoring::analyze(
                        &incomplete.definition,
                        None,
                        &std::collections::BTreeSet::default(),
                    )
                    .expect("bounded incomplete candidate"),
                    presentation: Vec::new(),
                },
            ),
        },
    ));
    let mut explanation = program.inspect();
    explanation.runtime_requirements.clear();
    fixtures.push(success(
        "workflow-check",
        MethodResult::WorkflowCheck {
            report: report_reference(&WorkflowCheckReport {
                profiles: None,
                agent_nodes: Vec::new(),
                revision: Some(revision.clone()),
                presentation: Vec::new(),
                structure: WorkflowStructure::Valid {
                    outputs: program.node_outputs(),
                },
                dependencies: WorkflowDependencies::Admitted {
                    context: "/workspace/fixture".into(),
                },
                explanation: Some(Box::new(explanation)),
            }),
        },
    ));
    fixtures.push(request(
        "workflow-save",
        Method::SourcesWrite {
            execution_session: None,
            target: target.clone(),
            expected_revision: revision.clone(),
            mutation: SourceMutation::Workflow {
                id: id.clone(),
                edit: WorkflowEdit::Replace {
                    document: Box::new(document_reference(definition)),
                },
            },
        },
    ));
    fixtures.push(ProtocolMessage::Response(Response::Failure(Failure {
        jsonrpc: JsonRpcVersion::V2,
        id: Some(RequestId::String("workflow-save".into())),
        error: RpcError {
            code: -32000,
            message: "invalid Workflow".into(),
            data: Some(super::protocol::ErrorData::WorkflowInvalid {
                diagnostic: Box::new(WorkflowDiagnostic {
                    path: "block.nodes.start".into(),
                    category: "workflow_language".into(),
                    reason: "Workflow graph, control structure, or configured bound is invalid"
                        .into(),
                    correction: None,
                    detail: None,
                    line: None,
                    column: None,
                }),
            }),
        },
    })));
    let attachment_target = AttachmentTarget {
        node_id: crate::local_runtime::session::SessionNodeId::new(
            "node_00000000-0000-7000-8000-000000000001",
        ),
        session_id: crate::local_runtime::session::SessionId::new(
            "ses_00000000-0000-7000-8000-000000000001",
        ),
        conversation_id: crate::runtime::identity::ConversationId::new(
            "conv_00000000-0000-7000-8000-000000000001",
        ),
        runtime_incarnation: serde_json::from_str("9007199254740993").expect("incarnation fixture"),
        attachment_id: crate::session_view::types::AttachmentId::new("attachment-fixture"),
    };
    let run_id = rustx_transcript::runtime::workflow::WorkflowRunId {
        conversation_id: attachment_target.conversation_id.clone(),
        origin: rustx_transcript::runtime::workflow::WorkflowRunOrigin::Tool {
            occurrence: None,
            attempt_id: crate::runtime::identity::AttemptId::new("attempt-run-fixture"),
        },
        invocation: 1,
    };
    fixtures.push(request(
        "workflow-trace-location",
        Method::TraceLocateWorkflow {
            target: attachment_target.clone(),
            run_id: run_id.clone(),
        },
    ));
    fixtures.push(request(
        "agent-workflow-trace-location",
        Method::AgentTraceLocateWorkflow {
            target: attachment_target.clone(),
            agent_id: crate::runtime::identity::AgentId::new("agent-fixture"),
            run_id: run_id.clone(),
        },
    ));
    fixtures.push(success(
        "workflow-trace-unavailable",
        MethodResult::TraceWorkflowLocation { location: None },
    ));
    let snapshot_cut = crate::observation::cut::ViewSources {
        canonical_foreground: None,
        collection_cuts: crate::observation::metadata::MetadataFragment::default(),
        domain_revisions: crate::observation::metadata::MetadataFragment::default(),
        conversation_id: attachment_target.conversation_id.clone(),
        activation_id: None,

        live: None,
        through: 12,
        source_cut: None,
    };
    fixtures.push(request(
        "workflow-run-snapshot-header",
        Method::ConversationWorkflowRunSnapshotHeader {
            target: attachment_target.clone(),
            agent_id: None,
            cut: Some(snapshot_cut.clone()),
            run_id: run_id.clone(),
        },
    ));
    fixtures.push(success(
        "workflow-run-snapshot-header",
        MethodResult::WorkflowRunSnapshotHeader {
            header: Some(crate::runtime::workflow::WorkflowRunSnapshotHeader {
                run_id: run_id.clone(),
                workflow_id: id.clone(),
                program_digest: program.tool_identity().program_digest,
                source_revision: revision.clone(),
                snapshot_digest: "0".repeat(64),
                has_source_presentation: false,
                byte_length: 128,
                sha256: "a".repeat(64),
            }),
        },
    ));
    fixtures.push(request(
        "workflow-run-snapshot-chunk",
        Method::ConversationWorkflowRunSnapshotChunk {
            target: attachment_target.clone(),
            agent_id: None,
            cut: Some(snapshot_cut.clone()),
            run_id: run_id.clone(),
            offset: 0,
            limit: crate::runtime::workflow::WORKFLOW_SNAPSHOT_CHUNK_BYTES,
        },
    ));
    fixtures.push(success(
        "workflow-run-snapshot-chunk",
        MethodResult::WorkflowRunSnapshotChunk {
            chunk: Some(crate::runtime::workflow::WorkflowRunSnapshotChunk {
                offset: 0,
                data: "e30=".into(),
                next_offset: None,
            }),
        },
    ));
    fixtures.push(request(
        "session-workflow-run-snapshot-header",
        Method::SessionWorkflowRunSnapshotHeader {
            session_id: attachment_target.session_id.clone(),
            node_id: None,
            cut: snapshot_cut.clone(),
            run_id: run_id.clone(),
        },
    ));
    fixtures.push(request(
        "session-workflow-run-snapshot-chunk",
        Method::SessionWorkflowRunSnapshotChunk {
            session_id: attachment_target.session_id.clone(),
            node_id: None,
            cut: snapshot_cut.clone(),
            run_id: run_id.clone(),
            offset: 0,
            limit: crate::runtime::workflow::WORKFLOW_SNAPSHOT_CHUNK_BYTES,
        },
    ));
    let node_instance = rustx_transcript::runtime::workflow::WorkflowNodeInstance {
        block: rustx_transcript::runtime::workflow::WorkflowBlockInstance {
            run: run_id,
            definition: rustx_transcript::runtime::workflow::WorkflowDefinitionPath {
                workflow_id: id.clone(),
                blocks: Vec::new(),
            },
            invocations: vec![0],
        },
        node: "start".into(),
        visit: 1,
    };
    fixtures.push(request(
        "conversation-workflow-trace-node",
        Method::ConversationWorkflowTraceNode {
            target: attachment_target.clone(),
            agent_id: None,
            cut: snapshot_cut.clone(),
            instance: node_instance.clone(),
        },
    ));
    fixtures.push(request(
        "session-workflow-trace-node",
        Method::SessionWorkflowTraceNode {
            session_id: attachment_target.session_id,
            node_id: None,
            cut: snapshot_cut,
            instance: node_instance.clone(),
        },
    ));
    fixtures.push(success(
        "workflow-trace-node",
        MethodResult::WorkflowTraceNode {
            node: Some(rustx_session::observation::WorkflowTraceNode {
                id: "workflow-node:1".into(),
                instance: node_instance,
                kind: None,
                state: rustx_session::observation::WorkflowNodeTraceState::Incomplete,
                timing: crate::observation::trace::TraceTiming {
                    started_at: chrono::DateTime::UNIX_EPOCH,
                    ended_at: None,
                    duration_ms: None,
                },
                input: None,
                output: None,
                definition: Some(crate::observation::trace::TraceFieldSource::Value {
                    field: crate::observation::trace::TraceFieldKind::Definition,
                    domain: "trace.records.1.detail.request.tools".into(),
                    item_offset: 0,
                    path: Vec::new(),
                    encoded_bytes: 128,
                }),
                input_preview: None,
                output_preview: None,
                input_omitted: false,
                output_omitted: false,
                child: None,
                child_agent_id: None,
            }),
        },
    ));
}

#[allow(clippy::too_many_lines)]
fn schedule_fixtures(fixtures: &mut Vec<ProtocolMessage>) {
    use crate::scheduler::{
        ScheduleAction, ScheduleCommand, ScheduleCommandResult, ScheduleCreate, ScheduleEdit,
        ScheduleId, ScheduleKind, ScheduleMutation, ScheduleStatus, ScheduleTarget, ScheduleValue,
        SessionTarget,
    };
    const EXACT: u64 = 9_007_199_254_740_993;
    let session_id =
        crate::runtime::identity::SessionId::new("ses_00000000-0000-7000-8000-000000000001");
    let node_id =
        crate::runtime::identity::SessionNodeId::new("node_00000000-0000-7000-8000-000000000001");
    let id = ScheduleId("schedule-1".into());
    let due = chrono::DateTime::parse_from_rfc3339("2026-10-24T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let snapshot = ScheduleValue {
        id: id.clone(),
        revision: EXACT,
        title: "Native reminder".into(),
        kind: ScheduleKind::Rrule,
        rrule: "DTSTART:20261024T100000Z\nRRULE:FREQ=DAILY".into(),
        prompt: Some("Read this reminder separately".into()),
        prompt_ref: None,
        workflow_id: None,
        workflow_arguments: None,
        pinned_workflow_version: None,
        target: ScheduleTarget::Session {
            session_id: session_id.clone(),
        },
        status: ScheduleStatus::Active,
        scheduled_at: Some(due),
        scheduled_at_local: Some("2026-10-24T10:00:00".into()),
        timezone: "UTC".into(),
        updated_at: due,
        last_delivery: None,
        last_error: None,
    };
    for (name, method) in [
        (
            "schedule-catalog",
            Method::ScheduleCatalog {
                session_id: None,
                after: Some(
                    crate::local_runtime::session_runtime_manager::ScheduleCatalogCursor {
                        offset: EXACT,
                    },
                ),
                limit: 100,
                query: Some("reminder".into()),
            },
        ),
        (
            "schedule-prompt-page",
            Method::SchedulePromptPage {
                id: id.clone(),
                revision: EXACT,
                ordinal: 0,
            },
        ),
        (
            "schedule-list",
            Method::ScheduleList {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                offset: EXACT,
                limit: 100,
            },
        ),
        (
            "schedule-get",
            Method::ScheduleGet {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                id: id.clone(),
            },
        ),
        (
            "schedule-command",
            Method::ScheduleCommand {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                command: ScheduleCommand {
                    command_id: "stable-reminder-command".into(),
                    mutation: ScheduleMutation::Create(ScheduleCreate {
                        title: snapshot.title.clone(),
                        rrule: snapshot.rrule.clone(),
                        target: SessionTarget::ThisSession,
                        prompt: snapshot.prompt.clone(),
                        workflow_id: None,
                        workflow_arguments: None,
                    }),
                },
            },
        ),
        (
            "schedule-cas",
            Method::ScheduleCommand {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                command: ScheduleCommand {
                    command_id: "stable-disable-command".into(),
                    mutation: ScheduleMutation::Edit(ScheduleEdit {
                        id,
                        revision: EXACT,
                        action: ScheduleAction::Update,
                        title: None,
                        rrule: None,
                        target: None,
                        active: Some(false),
                        prompt: None,
                        workflow_id: None,
                        workflow_arguments: None,
                    }),
                },
            },
        ),
    ] {
        fixtures.push(ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(name.into()),
            call: method,
        })));
    }
    for (name, result) in [
        (
            "schedule-prompt-page",
            MethodResult::SchedulePromptPage {
                data_base64: Some("YWJj".into()),
            },
        ),
        (
            "schedule-catalog",
            MethodResult::ScheduleCatalog {
                page: crate::local_runtime::session_runtime_manager::ScheduleCatalogPage {
                    entries: vec![snapshot.clone()],
                    next: Some(
                        crate::local_runtime::session_runtime_manager::ScheduleCatalogCursor {
                            offset: EXACT,
                        },
                    ),
                },
            },
        ),
        (
            "schedule-list",
            MethodResult::Schedules {
                schedules: vec![snapshot.clone()],
                next_offset: Some(EXACT),
            },
        ),
        (
            "schedule-get",
            MethodResult::Schedule {
                schedule: Some(snapshot.clone()),
            },
        ),
        (
            "schedule-command",
            MethodResult::ScheduleCommand {
                result: ScheduleCommandResult::Applied {
                    receipt: Box::new(snapshot.clone()),
                },
            },
        ),
        (
            "schedule-cas",
            MethodResult::ScheduleCommand {
                result: ScheduleCommandResult::Conflict {
                    current: Box::new(snapshot),
                },
            },
        ),
    ] {
        fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
            Success {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::String(name.into()),
                result,
            },
        ))));
    }
    fixtures.push(ProtocolMessage::Notification(Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::ScheduleChanged {},
    }));
}

fn document_reference(
    document: &crate::workflow_file::WorkflowFileDocument,
) -> super::workflow_documents::WorkflowDocumentRef {
    use sha2::Digest;
    let bytes = super::wire::workflow_document_to_bytes(document).expect("document fixture");
    super::workflow_documents::WorkflowDocumentRef {
        id: "document-fixture".into(),
        byte_length: u32::try_from(bytes.len()).expect("fixture document below 16 MiB"),
        sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
    }
}

fn report_reference(
    report: &crate::local_runtime::workflow_authoring::WorkflowCheckReport,
) -> super::workflow_documents::WorkflowCheckReportRef {
    use sha2::Digest;
    let mut bytes = Vec::new();
    super::wire::write_workflow_check_report(report, &mut bytes).expect("report fixture");
    super::workflow_documents::WorkflowCheckReportRef {
        report_id: "report-fixture".into(),
        byte_length: bytes.len() as u64,
        sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
    }
}

#[allow(clippy::too_many_lines)]
fn environment_fixtures(fixtures: &mut Vec<ProtocolMessage>) {
    let source = crate::local_runtime::configuration::settings::SourceTarget::Workspace {
        directory: "/workspace".into(),
    };
    let path = "/workspace/file".to_owned();
    let params = super::command::ExecParams {
        session_id: crate::local_runtime::session::SessionId::new(
            "ses_00000000-0000-7000-8000-000000000001",
        ),
        command: vec!["/usr/bin/printf".into(), "%s".into(), "literal".into()],
        cwd: "/workspace".into(),
        env: std::collections::BTreeMap::new(),
        process_id: Some("process-fixture".into()),
        tty: false,
        stream_stdin: true,
        stream_stdout_stderr: true,
        output_bytes_cap: Some(65536),
        timeout_seconds: Some(rustx_execution_protocol::Seconds::from_secs(60)),
        size: None,
    };
    let methods = vec![
        Method::CommandExec(params),
        Method::CommandWrite(super::command::WriteParams {
            process_id: "process-fixture".into(),
            delta_base64: Some("AP8=".into()),
            close_stdin: true,
        }),
        Method::CommandResize {
            process_id: "process-fixture".into(),
            size: super::command::TerminalSize { rows: 24, cols: 80 },
        },
        Method::CommandTerminate {
            process_id: "process-fixture".into(),
        },
        Method::FsReadFile {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path: path.clone(),
            offset: 0,
            max_bytes: 65536,
            expected_revision: None,
        },
        Method::FsWriteFile {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path: path.clone(),
            data_base64: "aGk=".into(),
            expected_revision: Some("native-revision".into()),
        },
        Method::FsGetMetadata {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path: path.clone(),
        },
        Method::FsReadDirectory {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path: "/workspace".into(),
            offset: 0,
            limit: 32,
            expected_revision: None,
        },
        Method::FsCreateDirectory {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path: "/workspace/new".into(),
            recursive: true,
        },
        Method::FsMove {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            source_path: path.clone(),
            destination_path: "/workspace/moved".into(),
        },
        Method::FsCopy {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            source_path: path.clone(),
            destination_path: "/workspace/copy".into(),
            recursive: false,
        },
        Method::FsRemove {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            path,
            recursive: false,
            force: false,
        },
        Method::FsWatch {
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            watch_id: "watch-fixture".into(),
            path: "/workspace".into(),
        },
        Method::FsUnwatch {
            watch_id: "watch-fixture".into(),
        },
        Method::SkillsList {
            target: source.clone(),
            execution_session: Some(crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            )),
            offset: 0,
            limit: 32,
            expected_revision: None,
        },
        Method::SkillsRead {
            target: source.clone(),
            execution_session: Some(crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            )),
            name: "example".into(),
            kind: crate::local_runtime::skill_management::SkillContentKind::Instructions,
            offset: 0,
            max_bytes: 65536,
            expected_revision: None,
        },
        Method::PluginList(crate::local_runtime::plugin_management::PluginList {
            target: crate::local_runtime::plugin_management::PluginListTarget::User,
            cursor: None,
            limit: 32,
            binding: None,
            section: None,
        }),
        Method::PluginRefresh(crate::local_runtime::plugin_management::PluginRefresh {
            target: crate::local_runtime::plugin_management::PluginListTarget::User,
            binding: "example".to_owned().try_into().unwrap(),
            expected_revision: "source-revision:release-revision".into(),
            force: true,
        }),
        Method::SessionInputsWrite {
            resource_upload: None,
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            expected_revision: 3,
            session_config: None,
            session_resources: None,
            plugin_edit: Some(crate::local_runtime::session_inputs::SessionPluginEdit {
                binding: "example".to_owned().try_into().unwrap(),
                value: Some(crate::local_runtime::session_inputs::SessionPluginOverride::Disabled),
            }),
        },
        Method::McpCatalog {
            target: source,
            execution_session: Some(crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            )),
            id: crate::runtime::identity::McpServerId::new("example"),
            expected_revision: "source-revision".into(),
            kind: crate::tools::mcp::catalog::CatalogKind::Resources,
        },
    ];
    for (index, call) in methods.into_iter().enumerate() {
        fixtures.push(ProtocolMessage::Request(Box::new(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(format!("environment-{index}")),
            call,
        })));
    }
    fixtures.push(ProtocolMessage::Response(Response::Success(Box::new(
        Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("command-final".into()),
            result: MethodResult::CommandExec {
                result: super::command::ExecResult {
                    exit_code: Some(0),
                    status: super::command::ExecStatus::Completed,
                    stdout_base64: String::new(),
                    stderr_base64: String::new(),
                    stdout_truncated: false,
                    stderr_truncated: false,
                },
            },
        },
    ))));
    fixtures.push(ProtocolMessage::Notification(Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::CommandOutputDelta(super::command::OutputDelta {
            process_id: "process-fixture".into(),
            sequence: 9_007_199_254_740_993,
            stream: super::command::OutputStream::Stdout,
            delta_base64: "AP8=".into(),
            cap_reached: false,
        }),
    }));
    fixtures.push(ProtocolMessage::Notification(Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::FsChanged(super::filesystem::Changed {
            watch_id: "watch-fixture".into(),
            changed_paths: vec!["/workspace/file".into()],
            resync_required: true,
            retired: false,
        }),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    // Closed scalar schema acceptance must equal authoritative serde acceptance;
    // every accepted spelling must serialize back identically (canonicality).
    fn scalar_agrees<T: serde::de::DeserializeOwned + serde::Serialize>(
        validator: &jsonschema::Validator,
        text: &str,
        expected: bool,
    ) {
        let wire = serde_json::json!(text);
        assert_eq!(validator.is_valid(&wire), expected, "schema: {text:?}");
        let parsed = serde_json::from_value::<T>(wire.clone());
        assert_eq!(parsed.is_ok(), expected, "serde: {text:?}");
        if let Ok(parsed) = parsed {
            assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
        }
    }

    #[test]
    fn child_reading_has_only_exact_parent_agent_read_authority() {
        let requests = fixtures()
            .into_iter()
            .filter_map(|fixture| match fixture {
                super::ProtocolMessage::Request(request)
                    if matches!(
                        request.call,
                        super::Method::AgentTranscript { .. } | super::Method::AgentTurns { .. }
                    ) =>
                {
                    Some(*request)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(requests.len(), 2);
        for request in requests {
            let value = serde_json::to_value(&request).unwrap();
            let validator = jsonschema::validator_for(&protocol_schema()).unwrap();
            assert!(validator.is_valid(&value));
            let mut arbitrary = value.clone();
            arbitrary["params"]["conversation_id"] =
                serde_json::json!("conv_00000000-0000-7000-8000-000000000002");
            assert!(serde_json::from_value::<super::Request>(arbitrary.clone()).is_err());
            assert!(!validator.is_valid(&arbitrary));
            for method in [
                "subagent/attach",
                "subagent/turnStart",
                "subagent/steer",
                "subagent/interactionRespond",
                "subagent/setModel",
            ] {
                let mut write = value.clone();
                write["method"] = serde_json::json!(method);
                assert!(serde_json::from_value::<super::Request>(write.clone()).is_err());
                assert!(!validator.is_valid(&write));
            }
        }
    }

    #[test]
    fn finite_number_scalar_schema_equals_serde_domain() {
        use rustx_events::interaction::FiniteNumber;
        let schema = protocol_schema();
        let validator = jsonschema::validator_for(&schema["$defs"]["FiniteNumber"]).unwrap();
        for text in [
            "0000000000000000",
            "0000000000000001",
            "3ff0000000000000",
            "7fefffffffffffff",
            "ffefffffffffffff",
        ] {
            scalar_agrees::<FiniteNumber>(&validator, text, true);
            assert_eq!(FiniteNumber::from_wire(text).unwrap().to_wire(), text);
        }
        for text in [
            "7ff0000000000000",
            "fff0000000000000",
            "7ff8000000000000",
            "7fffffffffffffff",
            "fff8000000000000",
            "ffffffffffffffff",
            "8000000000000000",
            "3FF0000000000000",
            "3ff000000000000",
            "03ff0000000000000",
            "3ff0000000000000\n",
            "",
        ] {
            scalar_agrees::<FiniteNumber>(&validator, text, false);
            assert!(FiniteNumber::from_wire(text).is_err());
        }
        // Every sign/exponent combination, with zero, subnormal/payload, and
        // maximal mantissas, exercises the schema's exponent exclusion.
        for sign_exponent in 0_u64..4096 {
            for mantissa in [0, 1, (1_u64 << 52) - 1] {
                let text = format!("{:016x}", (sign_exponent << 52) | mantissa);
                scalar_agrees::<FiniteNumber>(
                    &validator,
                    &text,
                    FiniteNumber::from_wire(&text).is_ok(),
                );
            }
        }
    }

    #[test]
    fn exact_integer_scalar_schema_equals_serde_domain() {
        use rustx_events::interaction::ExactInteger;
        let schema = protocol_schema();
        let validator = jsonschema::validator_for(&schema["$defs"]["ExactInteger"]).unwrap();
        for text in [
            "0",
            "1",
            "-1",
            "9007199254740993",
            "9223372036854775807",
            "-9223372036854775808",
        ] {
            scalar_agrees::<ExactInteger>(&validator, text, true);
            assert_eq!(ExactInteger::parse(text).unwrap().to_string(), text);
        }
        for text in [
            "9223372036854775808",
            "-9223372036854775809",
            "9999999999999999999",
            "-9999999999999999999",
            "+1",
            "01",
            "-01",
            "-0",
            "1.0",
            "1e3",
            "",
            "1\n",
            "0\n",
            " 1",
        ] {
            scalar_agrees::<ExactInteger>(&validator, text, false);
            assert!(ExactInteger::parse(text).is_err());
        }
        for bound in [i128::from(i64::MIN), i128::from(i64::MAX)] {
            for digits in 0..19 {
                let scale = 10_i128.pow(digits);
                for delta in -1..=1 {
                    let value = (bound / scale) * scale + delta;
                    scalar_agrees::<ExactInteger>(
                        &validator,
                        &value.to_string(),
                        i64::try_from(value).is_ok(),
                    );
                }
            }
        }
    }

    #[test]
    fn response_envelopes_leave_domain_validation_to_the_native_owner() {
        let validator = jsonschema::validator_for(&protocol_schema()).unwrap();
        let request = fixtures()
            .into_iter()
            .find_map(|fixture| match fixture {
                ProtocolMessage::ClientReply(super::super::protocol::ClientReply::Success(
                    reply,
                )) if reply.result["type"] == "questionnaire" => {
                    Some(super::super::protocol::ClientReply::Success(reply))
                }
                _ => None,
            })
            .unwrap();
        let wire = serde_json::to_value(request).unwrap();
        assert!(validator.is_valid(&wire));
        let payload = wire["result"].clone();
        assert!(super::super::wire::interaction_response_from_value(payload.clone()).is_ok());
        for (index, invalid) in [
            (0, "9223372036854775808"),
            (0, "-0"),
            (1, "7ff0000000000000"),
            (1, "8000000000000000"),
        ] {
            let mut wire = wire.clone();
            wire["result"]["response"]["value"]["answers"][index]["answer"]["value"]["value"] =
                serde_json::json!(invalid);
            assert!(
                serde_json::from_value::<super::super::protocol::ClientReply>(wire.clone()).is_ok()
            );
            assert!(
                super::super::wire::interaction_response_from_value(wire["result"].clone())
                    .is_err()
            );
        }
    }
    #[test]
    fn committed_rust_artifacts_are_current() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("protocol/app-server");
        let mut generations: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| {
                name.starts_with('v') && name.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            })
            .collect();
        generations.sort();
        assert_eq!(generations, ["v110.schema.json", "v110.ts"]);
        assert_eq!(
            std::fs::read_to_string(root.join("v110.schema.json")).unwrap(),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&protocol_schema()).unwrap()
            )
        );
        assert_eq!(
            std::fs::read_to_string(root.join("fixtures.json")).unwrap(),
            format!("{}\n", serde_json::to_string_pretty(&fixtures()).unwrap())
        );
    }

    #[test]
    fn mandatory_tool_arguments_round_trip_with_truthful_unavailability() {
        let wire = fixtures()
            .into_iter()
            .map(|fixture| serde_json::to_value(fixture).unwrap())
            .find(|wire| wire["id"] == "trace-tool-summary")
            .unwrap();
        let arguments = &wire["result"]["page"]["records"][0]["tool"]["arguments"];
        assert!(arguments["text"].as_str().unwrap().len() <= 512);
        assert_eq!(arguments["truncated"], true);
        let decoded: ProtocolMessage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
        let mut unavailable = wire;
        unavailable["result"]["page"]["records"][0]["tool"]["arguments"] = serde_json::Value::Null;
        let decoded: ProtocolMessage = serde_json::from_value(unavailable.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), unavailable);
    }

    #[test]
    fn direct_input_requires_an_exact_node() {
        let wire = fixtures()
            .into_iter()
            .map(|fixture| serde_json::to_value(fixture).unwrap())
            .find(|wire| wire["method"] == "turn/start")
            .unwrap();
        assert!(serde_json::from_value::<ProtocolMessage>(wire.clone()).is_ok());
        let validator = jsonschema::validator_for(&protocol_schema()).unwrap();
        for omit in [false, true] {
            let mut invalid = wire.clone();
            if omit {
                invalid["params"]["target"]
                    .as_object_mut()
                    .unwrap()
                    .remove("node_id");
            } else {
                invalid["params"]["target"]["node_id"] = serde_json::Value::Null;
            }
            assert!(serde_json::from_value::<ProtocolMessage>(invalid.clone()).is_err());
            assert!(!validator.is_valid(&invalid));
        }
    }

    #[test]
    fn scheduler_edits_distinguish_explicit_null_workflow_arguments_from_omission() {
        let mut wire = fixtures()
            .into_iter()
            .map(|fixture| serde_json::to_value(fixture).unwrap())
            .find(|wire| wire["method"] == "schedule/command" && wire["id"] == "schedule-cas")
            .unwrap();
        let mutation = &mut wire["params"]["command"]["mutation"];
        assert_eq!(mutation["revision"], "9007199254740993");
        assert!(mutation.get("workflow_arguments").is_none());
        mutation["workflow_arguments"] = serde_json::Value::Null;
        let request: Request = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), wire);
        assert!(
            jsonschema::validator_for(&protocol_schema())
                .unwrap()
                .is_valid(&wire)
        );
    }

    #[test]
    fn message_search_wire_preserves_exact_ordinals_and_tool_anchors() {
        let result = fixtures()
            .into_iter()
            .map(|fixture| serde_json::to_value(fixture).unwrap())
            .find(|wire| wire["result"]["type"] == "session_search_messages")
            .unwrap();
        let hit = &result["result"]["hits"][0];
        assert_eq!(hit["ordinal"], "9007199254740993");
        assert_eq!(hit["tool_occurrence"], 2);
        assert_eq!(hit["message_id"], "tool-fixture");
        assert_eq!(hit["anchor_message_id"], "assistant-fixture");
    }

    #[test]
    fn generated_wire_fixtures_round_trip_and_validate() {
        let schema = protocol_schema();
        let validator = jsonschema::validator_for(&schema).unwrap();
        for fixture in fixtures() {
            let json = serde_json::to_value(&fixture).unwrap();
            let decoded: ProtocolMessage = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(fixture, decoded);
            assert!(
                validator.is_valid(&json),
                "schema rejected {json}: {:?}",
                validator.iter_errors(&json).collect::<Vec<_>>()
            );
        }
    }
}
