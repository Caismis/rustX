//! Shared App Server semantic expectations for direct and future #36 drivers.
//!
//! Include this test-only module with `#[path = ".../support/app_server_conformance.rs"]`.
//! Supply one fresh connection and two distinct, idle Sessions in Policy mode.
//! Drivers implement message exchange only; framing, process setup, and transport
//! failure tests belong to their adapters. No production transport API is added.

use futures_util::future::BoxFuture;
use rustx::app_server::connection::AppServerConnection;
use rustx::app_server::protocol::*;
use rustx::local_runtime::session::SessionId;
use rustx::runtime::types::ApprovalMode;

/// A driver must support concurrent requests on one connection and preserve IDs.
pub trait AppServerConformanceDriver: Sync {
    fn request(&self, request: Request) -> BoxFuture<'_, Response>;
    fn next_notification(&self) -> BoxFuture<'_, Notification>;
}

/// Direct baseline; future stdio/WebSocket drivers exchange the same DTOs.
#[allow(dead_code)] // Transport-only integration targets use the concrete drivers.
pub struct DirectDriver<'a>(pub &'a AppServerConnection);

impl AppServerConformanceDriver for DirectDriver<'_> {
    fn request(&self, request: Request) -> BoxFuture<'_, Response> {
        Box::pin(self.0.handle_request(request))
    }

    fn next_notification(&self) -> BoxFuture<'_, Notification> {
        Box::pin(self.0.next_notification())
    }
}

/// Resolve a Session choice before constructing an exact Thread request.
pub async fn thread_id(
    driver: &impl AppServerConformanceDriver,
    session: SessionId,
) -> rustx::runtime::identity::ConversationId {
    let Response::Success(response) = driver
        .request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String(format!("resolve-thread-{}", uuid::Uuid::new_v4())),
            call: Method::SessionRead {
                session_id: session,
            },
        })
        .await
    else {
        panic!("resolve Session")
    };
    let MethodResult::Session { session } = response.result else {
        panic!("Session projection")
    };
    session.active_conversation_id
}

fn initialize(version: u16) -> Method {
    Method::Initialize(InitializeParams {
        protocol_version: version,
        client: ClientIdentity {
            name: "conformance".into(),
            version: "1".into(),
        },
        presentation: PresentationCapabilities::default(),
    })
}

async fn call(driver: &impl AppServerConformanceDriver, id: i64, call: Method) -> MethodResult {
    let Response::Success(response) = driver
        .request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(id),
            call,
        })
        .await
    else {
        panic!("expected success for request {id}")
    };
    assert_eq!(response.jsonrpc, JsonRpcVersion::V2);
    assert_eq!(response.id, RequestId::Integer(id));
    response.result
}

async fn checkpoint_and_subscribe(
    driver: &impl AppServerConformanceDriver,
    target: &AttachmentTarget,
    id: i64,
) -> rustx::runtime_client::checkpoint::RuntimeClientCheckpoint {
    let MethodResult::Checkpoint { checkpoint } = call(
        driver,
        id,
        Method::SessionCheckpoint {
            trace_records: vec![],
            target: target.clone(),
        },
    )
    .await
    else {
        panic!("checkpoint")
    };
    let MethodResult::Subscribed {
        target: following,
        after_cursor,
        registration_id,
        ..
    } = call(
        driver,
        id + 1,
        Method::SessionSubscribe {
            target: target.clone(),
            after_cursor: checkpoint.cursor,
        },
    )
    .await
    else {
        panic!("subscription receipt")
    };
    assert_eq!(following, *target);
    assert_eq!(after_cursor, checkpoint.cursor);
    assert_ne!(registration_id, "");
    *checkpoint
}

/// One semantic parity scenario. The caller supplies only an outer liveness guard.
/// All observations come from bounded native checkpoints/events.
#[allow(clippy::too_many_lines)]
pub async fn representative_scenario(
    driver: &impl AppServerConformanceDriver,
    sessions: [SessionId; 2],
) {
    assert_ne!(sessions[0], sessions[1]);
    for version in [6, 25, 26, 39] {
        let mismatch_id = RequestId::String(format!("version-mismatch-{version}"));
        let Response::Failure(failure) = driver
            .request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: mismatch_id.clone(),
                call: initialize(version),
            })
            .await
        else {
            panic!("unsupported version accepted")
        };
        assert_eq!(failure.id, Some(mismatch_id));
        assert_eq!(
            failure.error.data,
            Some(ErrorData::UnsupportedVersion {
                supported: APP_SERVER_PROTOCOL_VERSION,
                requested: version,
            })
        );
    }
    assert!(matches!(
        call(driver, 0, initialize(APP_SERVER_PROTOCOL_VERSION)).await,
        MethodResult::Initialized {
            protocol_version: APP_SERVER_PROTOCOL_VERSION,
            ..
        }
    ));

    let (a, b) = tokio::join!(
        call(
            driver,
            1,
            Method::SessionAttach {
                thread_id: thread_id(driver, sessions[0].clone()).await
            }
        ),
        call(
            driver,
            2,
            Method::SessionAttach {
                thread_id: thread_id(driver, sessions[1].clone()).await
            }
        ),
    );
    let MethodResult::Attached { target: a, .. } = a else {
        panic!("attach A")
    };
    let MethodResult::Attached { target: b, .. } = b else {
        panic!("attach B")
    };
    assert_eq!(a.session_id, sessions[0]);
    assert_eq!(b.session_id, sessions[1]);
    assert_ne!(a.conversation_id, b.conversation_id);
    let checkpoint_a = checkpoint_and_subscribe(driver, &a, 101).await;
    let checkpoint_b = checkpoint_and_subscribe(driver, &b, 103).await;
    let snapshot_a = checkpoint_a.snapshot;
    let snapshot_b = checkpoint_b.snapshot;
    assert_eq!(snapshot_a.conversation_id, a.conversation_id);
    assert_eq!(snapshot_b.conversation_id, b.conversation_id);
    assert_eq!(snapshot_a.effective_approval_mode, ApprovalMode::Plan);
    assert_eq!(snapshot_b.effective_approval_mode, ApprovalMode::Plan);

    // Every carrier validates exact parent authority before native child lookup.
    let child_id = rustx::runtime::identity::AgentId::new(a.conversation_id.as_str());
    let response = driver
        .request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(374),
            call: Method::AgentTranscript {
                target: a.clone(),
                agent_id: child_id.clone(),
                at: rustx::durable::reading::ConversationWindowAt::Latest,
                limit: 32,
            },
        })
        .await;
    let Response::Failure(failure) = response else {
        panic!("a Conversation id is not a Subagent authority")
    };
    assert_eq!(
        failure.error.data,
        Some(ErrorData::UnknownAgent {
            agent_id: child_id.clone()
        })
    );

    for call in [
        Method::AgentTraceLocateTool {
            target: a.clone(),
            agent_id: child_id.clone(),
            locator: rustx::runtime_client::trace::TraceToolLocator {
                occurrence: rustx::observation::tool::RuntimeClientToolOccurrence {
                    locator: rustx::observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: rustx::runtime::identity::MessageId::new("missing-assistant"),
                    },
                    block_index: rustx::message::types::ContentBlockIndex::new(0),
                },
                call_id: Some(rustx::runtime::identity::ToolCallId::new("call")),
                tool_id: Some(rustx::runtime::identity::ToolId::new("tool-bash")),
            },
        },
        Method::AgentTrace {
            target: a.clone(),
            agent_id: child_id.clone(),
            before: None,
            limit: 32,
            records: Vec::new(),
        },
        Method::AgentTraceDetail {
            target: a.clone(),
            agent_id: child_id.clone(),
            record_id: "trace:1".into(),
        },
    ] {
        let response = driver
            .request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(375),
                call,
            })
            .await;
        let Response::Failure(failure) = response else {
            panic!("child Trace requires a registered Agent identity");
        };
        assert_eq!(
            failure.error.data,
            Some(ErrorData::UnknownAgent {
                agent_id: child_id.clone()
            })
        );
    }

    let receipt = call(
        driver,
        3,
        Method::ConfigurationReconcile {
            target: rustx::local_runtime::configuration::settings::SourceTarget::User,
        },
    )
    .await;
    assert!(matches!(receipt, MethodResult::ConfigurationReceipt { .. }));

    let mut pending_scopes =
        std::collections::HashSet::from([a.session_id.to_string(), b.session_id.to_string()]);
    while !pending_scopes.is_empty() {
        let notification = driver.next_notification().await;
        if let NotificationMethod::ConfigurationChanged {
            application: descriptor,
        } = notification.notification
            && pending_scopes.contains(&descriptor.scope)
        {
            let application = descriptor
                .inline
                .as_deref()
                .expect("bounded fixture application");
            if application.units.values().all(|unit| {
                !matches!(
                    unit,
                    rustx::local_runtime::configuration::application::UnitApplication::Preparing
                        | rustx::local_runtime::configuration::application::UnitApplication::Ready
                )
            }) {
                pending_scopes.remove(&descriptor.scope);
            }
        }
    }

    let result = call(
        driver,
        4,
        Method::ConfigurationReconcile {
            target: rustx::local_runtime::configuration::settings::SourceTarget::User,
        },
    )
    .await;
    assert_eq!(result, receipt);

    assert!(matches!(
        call(driver, 7, Method::SessionDetach { target: a.clone() }).await,
        MethodResult::Detached {}
    ));
    let MethodResult::Attached {
        target: replacement,
        ..
    } = call(
        driver,
        8,
        Method::SessionAttach {
            thread_id: a.conversation_id.clone(),
        },
    )
    .await
    else {
        panic!("reattach A")
    };
    let Response::Failure(stale) = driver
        .request(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(80),
            call: Method::TurnCancel {
                turn_id: rustx::runtime::identity::AttemptId::new("obsolete-turn"),
                target: a.clone(),
            },
        })
        .await
    else {
        panic!("obsolete controller accepted")
    };
    assert_eq!(stale.error.data, Some(ErrorData::StaleAttachment));
    assert_ne!(replacement.attachment_id, a.attachment_id);
    assert_eq!(replacement.runtime_incarnation, a.runtime_incarnation);
    assert_eq!(replacement.conversation_id, a.conversation_id);
    let snapshot = checkpoint_and_subscribe(driver, &replacement, 108)
        .await
        .snapshot;
    assert_eq!(snapshot.conversation_id, a.conversation_id);
    assert_eq!(snapshot.effective_approval_mode, ApprovalMode::Plan);
    assert_eq!(
        snapshot.resources.revision.get(),
        snapshot_a.resources.revision.get()
    );
    let MethodResult::Checkpoint {
        checkpoint: checkpoint_1,
    } = call(
        driver,
        9,
        Method::SessionCheckpoint {
            trace_records: vec![],
            target: b.clone(),
        },
    )
    .await
    else {
        panic!("snapshot B")
    };
    let snapshot = checkpoint_1.snapshot;
    assert_eq!(snapshot.conversation_id, b.conversation_id);
    assert_eq!(snapshot.effective_approval_mode, ApprovalMode::Plan);
    assert_eq!(
        snapshot.resources.revision.get(),
        snapshot_b.resources.revision.get()
    );
    call(
        driver,
        10,
        Method::SessionDetach {
            target: replacement,
        },
    )
    .await;
    call(driver, 11, Method::SessionDetach { target: b }).await;
}
