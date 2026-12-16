//! Submitted creation owns the native loading flight and its receipt clock.
use super::*;
use crate::local_runtime::composition::SubmissionIntent;

const ALL_TOOLS: &[&str] = &[
    "list_mcp_resource_templates",
    "list_mcp_resources",
    "read_mcp_resource",
    TOOL,
];

async fn submit(fixture: &mut Fixture, workspace: usize) -> SessionSnapshot {
    let created = fixture
        .manager
        .create_session_submitted(
            SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[workspace].clone(),
                model: None,
            },
            Vec::new(),
            SubmissionIntent::now(),
        )
        .await
        .unwrap();
    let session = fixture
        .manager
        .sessions
        .rename_session(&created.session.id, "First submission fixture")
        .await
        .unwrap();
    fixture.sessions.push(session.clone());
    session
}
async fn first_request(fixture: &Fixture, session: &SessionSnapshot, expected: &[&str]) {
    fixture.manager.load(&session.id, None).await.unwrap();
    let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
    runtime.submit_inbound(input("request-A")).await.unwrap();
    fixture.gates[0].wait_entered().await;
    let bodies = fixture.provider.request_bodies();
    assert_eq!(bodies.len(), 1);
    let request: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let mut names: Vec<_> = request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        expected,
        "native capability availability: {:?}",
        runtime.capability().availability()
    );
    if expected.contains(&TOOL) {
        assert_eq!(tool_schema(&bodies[0]).as_deref(), Some("string"));
    }
    fixture.gates[0].release();
}
fn only_mcp(fixture: &Fixture, workspace: usize) {
    let path = fixture.workspaces[workspace].join("rustx.toml");
    let mut document: toml::Value =
        toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let tools = document["agent"]["tools"].as_table_mut().unwrap();
    let disabled = [
        "read",
        "write",
        "edit",
        "find",
        "ls",
        "grep",
        "bash",
        "present",
        "ask_user_question",
    ]
    .into_iter()
    .map(|name| (name.into(), toml::Value::from("disabled")))
    .collect();
    tools.insert("native".into(), toml::Value::Table(disabled));
    tools.insert("mode".into(), "direct".into());
    std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
}

#[tokio::test]
async fn submitted_creation_ack_does_not_wait_for_discovery_and_preserves_the_receipt_deadline() {
    use super::super::super::protocol::initialize;
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{
        JsonRpcVersion, Method, MethodResult, Request, RequestId, Response,
    };
    use crate::local_runtime::config::McpStartupPolicyDocument;

    // Launch real Client supervisors before advancing the virtual MCP clock.
    // Supervisor setup measures its timeout against the system clock.
    for cancel in [true, false] {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        mcp.control.gate.arm();
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 0);

        tokio::time::pause();
        let received = tokio::time::Instant::now();
        let reply = connection.admitted_request_for_test(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(61),
            call: Method::SessionCreate {
                input_references: None,
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
                settings: SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: fixture.workspaces[0].clone(),
                    model: None,
                },
                submission: true,
            },
        });
        tokio::time::resume();
        let response = bounded(reply).await;
        let Response::Success(reply) = response.produced() else {
            panic!("expected successful creation");
        };
        let MethodResult::SessionTransition { session, .. } = &reply.result else {
            panic!("expected durable Session identity");
        };
        let session = fixture
            .manager
            .sessions
            .rename_session(&session.id, "Submitted before MCP readiness")
            .await
            .unwrap();
        fixture.sessions.push(session.clone());
        bounded(mcp.control.gate.entered()).await;
        let flight = {
            let registry = fixture.manager.registry.0.lock().unwrap();
            assert_eq!(registry.pending_creations, 0);
            let Entry::Loading(flight) = &registry.entries[&session.active_conversation_id] else {
                panic!("expected one loading flight after the ACK");
            };
            flight.clone()
        };
        assert_eq!(fixture.manager.diagnostics().loading, 1);
        let deadline = received
            + McpStartupPolicyDocument::default()
                .wait_timeout_seconds
                .duration();
        assert_eq!(flight.startup.deadline().deadline(), Some(deadline));
        assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
        if cancel {
            bounded(fixture.manager.unload(&session.active_conversation_id))
                .await
                .unwrap();
            let mut completed = mcp.control.completed.subscribe();
            mcp.control.gate.release();
            bounded(completed.wait_for(|count| *count == 1))
                .await
                .unwrap();
            assert!(fixture.manager.is_empty());
            assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
        } else {
            tokio::time::pause();
            tokio::time::advance(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .await;
            assert!(flight.startup.deadline().has_expired());
            // A remote answer arriving after expiry cannot publish the source.
            mcp.control.gate.release();
            tokio::time::resume();
            let failure = bounded(flight.wait()).await.operation_result().unwrap_err();
            assert!(
                failure
                    .to_string()
                    .contains("first-submission wait deadline"),
                "{failure}"
            );
            assert_eq!(
                fixture.manager.load(&session.id, None).await.unwrap_err(),
                failure
            );
            assert_eq!(fixture.manager.diagnostics().loaded, 0);
            assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
        }
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
        fixture.close().await;
        mcp.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submitted_failure_before_attach_is_terminal_until_an_explicit_new_submission() {
    bounded(async {
        let mcp = McpFixture::named("wrong_tool").await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        let path = fixture.workspaces[0].join("rustx.toml");
        let mut document: toml::Value = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        document["agent"]["tools"]["sources"]["late"]["selection"] =
            toml::Value::Array(vec![TOOL.into()]);
        std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
        let session = submit(&mut fixture, 0).await;
        let flight = {
            let registry = fixture.manager.registry.0.lock().unwrap();
            match registry.entries.get(&session.active_conversation_id) {
                Some(Entry::Loading(flight)) => flight.clone(),
                None => registry.failed_submissions[&session.active_conversation_id].clone(),
                entry => panic!("required selection must fail, got {entry:?}"),
            }
        };
        let startup = &flight.startup;
        let failure = flight.wait().await.operation_result().unwrap_err();
        let deadline = startup.deadline().deadline();
        for _ in 0..3 {
            assert_eq!(
                fixture.manager.load(&session.id, None).await.unwrap_err(),
                failure
            );
        }
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
        assert_eq!(startup.deadline().deadline(), deadline);
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        let connection =
            crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
        super::super::super::protocol::initialize(&connection).await;
        let mut previous = flight;
        for recovery in [false, true] {
            if recovery {
                super::super::super::protocol::call(
                    &connection,
                    30,
                    crate::app_server::protocol::Method::SessionRetryInitialization {
                        session_id: session.id.clone(),
                        node_id: None,
                    },
                )
                .await;
            } else {
                let receipt = fixture
                    .manager
                    .accept_submission_intent(
                        &session.id,
                        &session.active_node,
                        SubmissionIntent::now(),
                    )
                    .unwrap();
                fixture
                    .manager
                    .record_submission_intent(receipt)
                    .await
                    .unwrap();
            }
            let flight = {
                let registry = fixture.manager.registry.0.lock().unwrap();
                match registry.entries.get(&session.active_conversation_id) {
                    Some(Entry::Loading(flight)) => flight.clone(),
                    None => registry.failed_submissions[&session.active_conversation_id].clone(),
                    entry => panic!("retry must remain failed, got {entry:?}"),
                }
            };
            assert!(
                !Arc::ptr_eq(&previous, &flight),
                "recovery owns a fresh flight"
            );
            let failure = flight.wait().await.operation_result().unwrap_err();
            assert!(flight.startup.deadline().deadline().is_some());
            previous = flight;
            for _ in 0..2 {
                assert_eq!(
                    fixture.manager.load(&session.id, None).await.unwrap_err(),
                    failure
                );
            }
            assert_eq!(
                mcp.control.lists.load(Ordering::SeqCst),
                1,
                "recovery can reuse the qualified catalog"
            );
            assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 1);
            assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
        }
        replace_late_catalog(&fixture, &mcp, TOOL);
        super::super::super::protocol::call(
            &connection,
            31,
            crate::app_server::protocol::Method::SessionRetryInitialization {
                session_id: session.id.clone(),
                node_id: None,
            },
        )
        .await;
        first_request(&fixture, &session, &[TOOL]).await;
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 2);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_submission_failure_preserves_cold_history_and_trace_detail_without_reinitializing()
 {
    use super::super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::*;
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        let path = fixture.workspaces[0].join("rustx.toml");
        let mut document: toml::Value = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        document["agent"]["tools"]["sources"]["late"]["selection"] =
            toml::Value::Array(vec![TOOL.into()]);
        std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
        let session = submit(&mut fixture, 0).await;
        let identity = fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = identity.inspect_runtime().unwrap();
        let mut completion = SettlementReceiptWait::capture(&runtime);
        first_request(&fixture, &session, &[TOOL]).await;
        completion.wait().await;
        drop(completion);
        drop(runtime);
        fixture
            .manager
            .unload(identity.conversation_id())
            .await
            .unwrap();
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let read = || Method::SessionHistory {
            session_id: session.id.clone(),
            node_id: None,
            at: crate::durable::reading::ConversationWindowAt::Latest,
            limit: 32,
        };
        let MethodResult::SessionHistory { window: before, .. } =
            call(&connection, 10, read()).await
        else {
            panic!("committed cold history");
        };
        assert!(!before.page.entries.is_empty());
        assert!(
            serde_json::to_string(&before)
                .unwrap()
                .contains("request-A")
        );
        assert!(serde_json::to_string(&before).unwrap().contains("done"));
        let MethodResult::SessionTraceHistory { page, .. } = call(
            &connection,
            11,
            Method::SessionTraceHistory {
                session_id: session.id.clone(),
                node_id: None,
                before: None,
                limit: 32,
            },
        )
        .await
        else {
            panic!("committed trace index");
        };
        let record = page
            .records
            .iter()
            .find(|record| record.kind == crate::observation::trace::TraceKind::Request)
            .unwrap();
        let detail = || Method::SessionTraceHistoryDetail {
            session_id: session.id.clone(),
            node_id: None,
            record_id: record.id.clone(),
        };
        let MethodResult::SessionTraceHistoryDetail {
            page: before_detail,
            ..
        } = call(&connection, 12, detail()).await
        else {
            panic!("committed cold trace detail");
        };
        assert_eq!(before_detail.total, 1);
        replace_late_catalog(&fixture, &mcp, "missing_selected_tool");
        call(
            &connection,
            13,
            Method::SessionSubmissionIntent {
                session_id: session.id.clone(),
                node_id: session.active_node.clone(),
            },
        )
        .await;
        let failure = fixture.manager.load(&session.id, None).await.unwrap_err();
        assert_eq!(
            fixture.manager.residency(&session.active_conversation_id),
            ResidencyState::Unloaded
        );
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 2);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        let attach = || Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(14),
            call: Method::SessionAttach {
                thread_id: session.active_conversation_id.clone(),
            },
        };
        let original_error = connection.handle_request(attach()).await;
        assert!(matches!(original_error, Response::Failure(_)));
        for _ in 0..2 {
            let MethodResult::SessionHistory {
                conversation_id,
                window,
            } = call(&connection, 15, read()).await
            else {
                panic!("failed initialization must preserve committed history");
            };
            assert_eq!(conversation_id, session.active_conversation_id);
            assert_eq!(window.page.entries, before.page.entries);
            let MethodResult::SessionTraceHistoryDetail {
                conversation_id,
                page,
            } = call(&connection, 16, detail()).await
            else {
                panic!("failed initialization must preserve committed trace detail");
            };
            assert_eq!(conversation_id, session.active_conversation_id);
            assert_eq!(page.total, before_detail.total);
            assert_eq!(
                serde_json::to_value(&page.items).unwrap(),
                serde_json::to_value(&before_detail.items).unwrap()
            );
            assert_eq!(
                fixture.manager.load(&session.id, None).await.unwrap_err(),
                failure
            );
            let retained = connection.handle_request(attach()).await;
            assert_eq!(
                serde_json::to_value(retained).unwrap(),
                serde_json::to_value(&original_error).unwrap()
            );
            assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 2);
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
            assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
            assert_eq!(fixture.provider.request_bodies().len(), 1);
            assert_eq!(connection.attachment_counts(), (0, 0));
            assert_eq!(
                fixture.manager.residency(&session.active_conversation_id),
                ResidencyState::Unloaded
            );
        }
        connection.close();
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_branch_after_terminal_submission_failure_loads_the_selected_node_without_replay() {
    use super::super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::*;
    use crate::local_runtime::session::LineageSide;
    bounded(async {
        for path in ["attach", "submission", "retry", "explicit retry"] {
            let mcp = McpFixture::start().await;
            let mut fixture = Fixture::with_session_count(None, 0).await;
            configure(&fixture, &[("late", &mcp)]);
            only_mcp(&fixture, 0);
            let config = fixture.workspaces[0].join("rustx.toml");
            let mut document: toml::Value =
                std::fs::read_to_string(&config).unwrap().parse().unwrap();
            document["agent"]["tools"]["sources"]["late"]["selection"] =
                toml::Value::Array(vec![TOOL.into()]);
            std::fs::write(config, toml::to_string(&document).unwrap()).unwrap();
            let a = submit(&mut fixture, 0).await;
            let identity = fixture.manager.load(&a.id, None).await.unwrap();
            let runtime = identity.inspect_runtime().unwrap();
            let mut completion = SettlementReceiptWait::capture(&runtime);
            first_request(&fixture, &a, &[TOOL]).await;
            completion.wait().await;
            drop(completion);
            drop(runtime);
            fixture
                .manager
                .unload(&a.active_conversation_id)
                .await
                .unwrap();
            let connection = Arc::new(AppServerConnection::new(fixture.host.clone()));
            initialize(&connection).await;
            let MethodResult::SessionHistory { window, .. } = call(
                &connection,
                10,
                Method::SessionHistory {
                    session_id: a.id.clone(),
                    node_id: Some(a.active_node.clone()),
                    at: crate::durable::reading::ConversationWindowAt::Latest,
                    limit: 32,
                },
            )
            .await
            else {
                panic!("committed source history");
            };
            let cut = window
                .page
                .entries
                .iter()
                .filter_map(|entry| entry.completed_response.clone())
                .next_back()
                .unwrap();
            replace_late_catalog(&fixture, &mcp, "missing_selected_tool");
            call(
                &connection,
                11,
                Method::SessionSubmissionIntent {
                    session_id: a.id.clone(),
                    node_id: a.active_node.clone(),
                },
            )
            .await;
            let failure = fixture
                .manager
                .load(&a.id, Some(&a.active_node))
                .await
                .unwrap_err();
            let attach_a = || Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(12),
                call: Method::SessionAttach {
                    thread_id: a.active_conversation_id.clone(),
                },
            };
            let original = connection.handle_request(attach_a()).await;
            assert!(matches!(original, Response::Failure(_)));
            for _ in 0..2 {
                assert_eq!(
                    serde_json::to_value(connection.handle_request(attach_a()).await).unwrap(),
                    serde_json::to_value(&original).unwrap()
                );
            }
            {
                let registry = fixture.manager.registry.0.lock().unwrap();
                assert!(
                    registry
                        .failed_submissions
                        .contains_key(&a.active_conversation_id)
                );
                assert!(!registry.entries.contains_key(&a.active_conversation_id));
                assert!(!registry.by_session.contains_key(&a.id));
            }
            assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 2);
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
            replace_late_catalog(&fixture, &mcp, TOOL);
            let MethodResult::SessionTransition { session: b, .. } = call(
                &connection,
                13,
                Method::SessionBranch {
                    session_id: a.id.clone(),
                    node_id: a.active_node.clone(),
                    surface_revision: cut.surface_revision,
                    boundary: cut.closing_locator,
                    side: LineageSide::After,
                },
            )
            .await
            else {
                panic!("cold branch from committed source");
            };
            assert_eq!(b.id, a.id);
            assert_ne!(b.active_node, a.active_node);
            assert_ne!(b.active_conversation_id, a.active_conversation_id);
            assert_eq!(
                fixture
                    .manager
                    .sessions
                    .read_session(&a.id)
                    .await
                    .unwrap()
                    .active_node,
                b.active_node
            );
            if path == "retry" {
                call(
                    &connection,
                    14,
                    Method::SessionRetryInitialization {
                        session_id: a.id.clone(),
                        node_id: None,
                    },
                )
                .await;
                assert_eq!(
                    mcp.control.lists.load(Ordering::SeqCst),
                    2,
                    "retry must resolve B, not restart failed A"
                );
                assert!(
                    fixture
                        .manager
                        .registry
                        .0
                        .lock()
                        .unwrap()
                        .by_session
                        .is_empty()
                );
            }
            let probe = fixture.manager.probe(&b.active_conversation_id);
            probe.before_compose.arm();
            if path == "submission" {
                call(
                    &connection,
                    15,
                    Method::SessionSubmissionIntent {
                        session_id: b.id.clone(),
                        node_id: b.active_node.clone(),
                    },
                )
                .await;
            }
            let client = connection.clone();
            let thread_id = b.active_conversation_id.clone();
            let attaching = tokio::spawn(async move {
                call(&client, 16, Method::SessionAttach { thread_id }).await
            });
            probe.before_compose.entered().await;
            assert_eq!(
                fixture.manager.residency(&b.active_conversation_id),
                ResidencyState::Loading
            );
            let conflict = RuntimeManagerError::SessionAlreadyResident {
                session_id: a.id.clone(),
                resident_conversation: b.active_conversation_id.clone(),
                requested_conversation: a.active_conversation_id.clone(),
            };
            assert_eq!(
                fixture
                    .manager
                    .load(&a.id, Some(&a.active_node))
                    .await
                    .unwrap_err(),
                conflict
            );
            probe.before_compose.release();
            let MethodResult::Attached { target, .. } = attaching.await.unwrap() else {
                panic!("selected branch attaches");
            };
            assert_eq!(target.conversation_id, b.active_conversation_id);
            let loaded = fixture.manager.load(&b.id, None).await.unwrap();
            assert_eq!(loaded.conversation_id(), &b.active_conversation_id);
            assert_eq!(
                fixture
                    .manager
                    .load(&a.id, Some(&a.active_node))
                    .await
                    .unwrap_err(),
                conflict
            );
            // Retry replies are sent just before their native tasks release
            // the host and association owners counted by the Control lane.
            let mut operations = fixture.host.request_operations();
            operations.wait_for(|count| *count == 0).await.unwrap();
            let refused = connection
                .handle_request(Request {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(20),
                    call: Method::SessionRetryInitialization {
                        session_id: a.id.clone(),
                        node_id: Some(a.active_node.clone()),
                    },
                })
                .await;
            assert!(
                matches!(refused, Response::Failure(_)),
                "a live B must refuse explicit A recovery without clearing A's receipt"
            );
            operations.wait_for(|count| *count == 0).await.unwrap();
            call(
                &connection,
                17,
                Method::SessionRetryInitialization {
                    session_id: b.id.clone(),
                    node_id: None,
                },
            )
            .await;
            operations.wait_for(|count| *count == 0).await.unwrap();
            assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 3);
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
            assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
            assert_eq!(fixture.provider.request_bodies().len(), 1);
            call(&connection, 18, Method::SessionDetach { target }).await;
            fixture
                .manager
                .unload(loaded.conversation_id())
                .await
                .unwrap();
            assert_eq!(
                fixture
                    .manager
                    .load(&a.id, Some(&a.active_node))
                    .await
                    .unwrap_err(),
                failure
            );
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
            assert_eq!(fixture.provider.request_bodies().len(), 1);
            if path == "explicit retry" {
                let source = fixture.manager.probe(&a.active_conversation_id);
                source.before_compose.arm();
                call(
                    &connection,
                    19,
                    Method::SessionRetryInitialization {
                        session_id: a.id.clone(),
                        node_id: Some(a.active_node.clone()),
                    },
                )
                .await;
                source.before_compose.entered().await;
                assert_eq!(
                    fixture.manager.residency(&a.active_conversation_id),
                    ResidencyState::Loading
                );
                assert!(matches!(
                    fixture.manager.load(&b.id, None).await,
                    Err(RuntimeManagerError::SessionAlreadyResident { .. })
                ));
                source.before_compose.release();
                let recovered = fixture
                    .manager
                    .load(&a.id, Some(&a.active_node))
                    .await
                    .unwrap();
                assert_eq!(recovered.conversation_id(), &a.active_conversation_id);
                assert_eq!(
                    fixture
                        .manager
                        .sessions
                        .read_session(&a.id)
                        .await
                        .unwrap()
                        .active_node,
                    b.active_node
                );
                // Explicit A recovery uses the catalog qualified by B's load.
                assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 3);
                assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
                assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
                assert_eq!(fixture.provider.request_bodies().len(), 1);
                fixture
                    .manager
                    .unload(recovered.conversation_id())
                    .await
                    .unwrap();
            }
            connection.close();
            fixture.close().await;
            mcp.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_submission_failure_releases_residency_and_all_recovery_paths_reserve_again() {
    bounded(async {
        for recovery in ["retry", "submission", "replace"] {
            let mcp = McpFixture::named("wrong_tool").await;
            let mut fixture = Fixture::with_session_count(None, 0).await;
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .policy
                .max_resident_runtimes = Some(1);
            configure(&fixture, &[("late", &mcp)]);
            only_mcp(&fixture, 0);
            let path = fixture.workspaces[0].join("rustx.toml");
            let mut document: toml::Value =
                std::fs::read_to_string(&path).unwrap().parse().unwrap();
            document["agent"]["tools"]["sources"]["late"]["selection"] =
                toml::Value::Array(vec![TOOL.into()]);
            std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
            let a = submit(&mut fixture, 0).await;
            let failure = fixture.manager.load(&a.id, None).await.unwrap_err();
            let diagnostics = fixture.manager.diagnostics();
            assert_eq!(
                diagnostics.loaded + diagnostics.loading + diagnostics.unloading,
                0
            );

            // A known WriterAbsent failure must not block another submitted
            // creation or the ordinary cold-load admission path.
            let b = submit(&mut fixture, 1).await;
            let resident = fixture.manager.load(&b.id, None).await.unwrap();
            assert_eq!(fixture.manager.diagnostics().loaded, 1);
            assert_eq!(
                fixture.manager.load(&a.id, None).await.unwrap_err(),
                failure
            );
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
            for available in [false, true] {
                if available {
                    fixture
                        .manager
                        .unload(resident.conversation_id())
                        .await
                        .unwrap();
                    // Prove ordinary load also reclaims B's physically absent
                    // slot while A's retained error remains observable.
                    let reloaded = fixture.manager.load(&b.id, None).await.unwrap();
                    fixture
                        .manager
                        .unload(reloaded.conversation_id())
                        .await
                        .unwrap();
                    replace_late_catalog(&fixture, &mcp, TOOL);
                }
                let result = match recovery {
                    "retry" => {
                        fixture
                            .manager
                            .retry_failed_initialization(&a.id, None, SubmissionIntent::now())
                            .await
                    }
                    "submission" => {
                        let receipt = fixture
                            .manager
                            .accept_submission_intent(
                                &a.id,
                                &a.active_node,
                                SubmissionIntent::now(),
                            )
                            .unwrap();
                        fixture.manager.record_submission_intent(receipt).await
                    }
                    "replace" => fixture.manager.replace(&a.id, None).await.map(|_| ()),
                    _ => unreachable!(),
                };
                if available {
                    result.unwrap();
                    first_request(&fixture, &a, &[TOOL]).await;
                    assert_eq!(fixture.manager.diagnostics().loaded, 1);
                    assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
                } else {
                    assert_eq!(
                        result,
                        Err(RuntimeManagerError::ResidencyCapacity),
                        "{recovery}"
                    );
                    assert_eq!(
                        fixture.manager.load(&a.id, None).await.unwrap_err(),
                        failure
                    );
                    assert_eq!(fixture.manager.diagnostics().loaded, 1);
                    assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
                    assert_eq!(
                        fixture.provider.request_bodies(),
                        [] as [std::string::String; 0]
                    );
                }
            }
            fixture.close().await;
            mcp.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn committed_creation_durability_warning_keeps_the_loading_flight_and_send_clock() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        mcp.control.gate.arm();
        fixture
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .arm_write_fault_after_rename();
        let created = fixture
            .manager
            .create_session_submitted(
                SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: fixture.workspaces[0].clone(),
                    model: None,
                },
                Vec::new(),
                SubmissionIntent::now(),
            )
            .await
            .unwrap();
        assert!(created.durability_diagnostic.is_some());
        let startup = {
            let registry = fixture.manager.registry.0.lock().unwrap();
            let Entry::Loading(flight) = &registry.entries[&created.session.active_conversation_id]
            else {
                panic!("creation ACK must publish the loading flight");
            };
            flight.startup.clone()
        };
        let deadline = startup.deadline().deadline();
        assert!(deadline.is_some());
        let session = fixture
            .manager
            .sessions
            .rename_session(&created.session.id, "Committed with durability warning")
            .await
            .unwrap();
        fixture.sessions.push(session.clone());
        mcp.control.gate.entered().await;
        mcp.control.gate.release();
        first_request(&fixture, &session, ALL_TOOLS).await;
        assert_eq!(startup.deadline().deadline(), deadline);
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_model_request_can_use_cached_declaration_without_live_mcp_readiness() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
        fixture
            .manager
            .unload(&session.active_conversation_id)
            .await
            .unwrap();

        mcp.control.gate.arm();
        first_request(&fixture, &session, ALL_TOOLS).await;
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        mcp.control.gate.release();
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_session_first_submission_admits_the_configured_mcp_sources() {
    use super::super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{Method, MethodResult};
    use crate::tools::mcp::fixture::{self, FIXTURE_MODE_ENV, FixtureServer, TOOL_PREFIX_ENV};
    use std::io::Write as _;

    if let Some(marker) = std::env::var_os(FIXTURE_MODE_ENV) {
        std::fs::write(marker, []).unwrap();
        fixture::serve_stdio(FixtureServer::from_env()).await;
        return;
    }

    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        only_mcp(&fixture, 0);
        let workspace = &fixture.workspaces[0];
        let marker = workspace.join("stdio-started");
        let command = std::env::current_exe().unwrap();
        let args = fixture::fixture_spawn_args(concat!(
            module_path!(),
            "::bound_session_first_submission_admits_the_configured_mcp_sources"
        ).strip_prefix("rustx::").unwrap());
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(workspace.join(".agents/mcp.toml"))
                .unwrap(),
            "\n[mcp_servers.client]\ncommand = {:?}\nargs = {args:?}\nenv = {{ {FIXTURE_MODE_ENV} = {:?}, {TOOL_PREFIX_ENV} = 'client_' }}",
            command.display().to_string(),
            marker.display().to_string(),
        )
        .unwrap();
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(workspace.join("rustx.toml"))
                .unwrap(),
            "\n[agent.tools.sources.client]\nexposure = 'direct'\nselection = ['client_echo']",
        )
        .unwrap();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        let mut client = fixture.start_execution(0).await;
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
        assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        assert!(matches!(
            call(
                &connection,
                1,
                Method::SessionSubmissionIntent {
                    session_id: session.id.clone(),
                    node_id: session.active_node.clone(),
                },
            )
            .await,
            MethodResult::SubmissionIntentAccepted {}
        ));
        let expected = [&["client_echo"], ALL_TOOLS].concat();
        first_request(&fixture, &session, &expected).await;
        assert!(marker.exists());
        assert_eq!(mcp.control.discovers.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);

        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
        mcp.close().await;
    })
    .await;
}
