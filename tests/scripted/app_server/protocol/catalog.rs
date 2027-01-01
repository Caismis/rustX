#![allow(clippy::large_futures)]
use super::*;

#[tokio::test]
async fn archive_preflight_failures_reach_the_protocol_without_private_diagnostics() {
    use crate::runtime::identity::{AgentId, ConversationId, SubagentId, ToolCallId};
    use crate::session_archive::SessionArchivePrepareError;
    use rustx_session::Session;
    bounded(async {
        let f = Fixture::new().await;
        let root = crate::runtime::local_storage::ProductRoot::existing(&f.archive_root).unwrap();
        let catalog = crate::local_runtime::session::SessionCatalog::read_under_guard(&root).unwrap().unwrap();
        let session = &f.sessions[0];
        let store = Session::open(session.active_conversation_id.clone(), &catalog.database_path(&session.id)).unwrap();
        let child = ConversationId::generate();
        let (event, authority) = crate::local_runtime::session::tests::deletion_tests::admit_agent(crate::runtime::subagent::ownership_event(
            &AgentId::new("archive-parent"),
            &session.active_conversation_id, &SubagentId::for_conversation(&session.active_conversation_id, 1),
            &AgentId::new("archive-child"), &child, Some(&rustx_events::runtime::subagent::AgentTaskName::parse("explore_1").unwrap()), &rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool { delivery: None, invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent { call_id: ToolCallId::new("archive-child-call") } },
            &rustx_events::runtime::subagent::SubagentName::parse("explore").unwrap(),
            serde_json::from_value::<String>(serde_json::json!("sha256:definition")).unwrap(),
            serde_json::from_value::<String>(serde_json::json!(format!("sha256:{}", "a".repeat(64)))).unwrap(),
            rustx_events::types::SubagentOwnershipKind::Normal,
            &f.workspaces[0].clone(), chrono::Utc::now(),
        ));
        store.admit_agent_fixture(event, &authority).unwrap();
        let session = &f.sessions[1];
        let store = Session::open(session.active_conversation_id.clone(), &catalog.database_path(&session.id)).unwrap();
        let mut message = rustx_transcript::message::types::UserMessageBlock {
            id: crate::runtime::identity::MessageId::new("archive-artifact"), content: input("authored"),
            source: rustx_transcript::message::types::UserSource::Human, kind: rustx_transcript::message::types::InboundKind::default(), timestamp: None,
        };
        message.content.push(rustx_transcript::message::types::UserContentBlock::File(rustx_transcript::message::content::FileReference {
            artifact_id: crate::runtime::identity::ArtifactId::new("artifact_1"), name: None, mime_type: None, description: None,
        }));
        store.append_canonical(&rustx_transcript::message::types::MessageBlock::User(message)).unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        for (index, reason) in [SessionArchivePrepareError::DescendantUnavailable, SessionArchivePrepareError::ArtifactUnavailable].into_iter().enumerate() {
            let response = connection.handle_request(Request { jsonrpc: JsonRpcVersion::V2, id: RequestId::Integer(2),
                call: Method::SessionExportPrepare { session_id: f.sessions[index].id.clone() } }).await;
            let Response::Failure(failure) = response else { panic!("preflight returned a descriptor") };
            assert_eq!(failure.error.data, Some(ErrorData::ArchivePreparationFailed { reason }));
            assert_eq!(failure.error.message, reason.to_string());
            assert!(!failure.error.message.contains(f.archive_root.to_str().unwrap()));
            let encoded = serde_json::to_value(Response::Failure(failure.clone())).unwrap();
            assert!(jsonschema::validator_for(&crate::app_server::schema::protocol_schema()).unwrap().is_valid(&encoded));
            assert!(crate::app_server::schema::fixtures().iter().any(|fixture| {
                matches!(fixture, ProtocolMessage::Response(Response::Failure(item)) if item.error == failure.error)
            }));
            if index == 0 {
                let session = &f.sessions[0].id;
                std::fs::create_dir_all(catalog.allocation_path(session, &child)).unwrap();
                Session::open(child.clone(), &catalog.database_path(session)).unwrap().initialize(&[]).unwrap();
            }
        }
        assert_eq!(connection.attachment_counts(), (0, 0));
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn session_list_searches_by_identity_name_and_projection_open_no_store() {
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let session = &f.sessions[0];
        f.manager
            .sessions
            .rename_session(&session.id, "projection search name")
            .await
            .unwrap();
        assert!(
            f.manager
                .sessions
                .publish_display_preview(&session.id, "projection search line")
                .await
                .unwrap()
        );
        for query in [
            session.id.as_str().to_owned(),
            "projection search name".to_owned(),
            "projection search line".to_owned(),
        ] {
            let before = rustx_session::conversation_store_opens_on_this_thread();
            let MethodResult::Sessions { sessions, .. } = call(
                &connection,
                40,
                Method::SessionList {
                    query: Some(query),
                    offset: 0,
                    limit: 32,
                },
            )
            .await
            else {
                panic!("list")
            };
            let after = rustx_session::conversation_store_opens_on_this_thread();
            assert_eq!(
                after, before,
                "a catalog search never opens a conversation store"
            );
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, session.id);
            assert_eq!(sessions[0].name.as_deref(), Some("projection search name"));
            assert_eq!(
                sessions[0].preview.as_deref(),
                Some("projection search line")
            );
        }
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue422_multi_client_deletion_membership_converges_at_commit() {
    use crate::app_server::session_deletion::SessionDeletionResult as Deletion;
    bounded(async {
        for uncertain in [false, true] {
            let f = Fixture::with_session_count(None, 1).await;
            let a = AppServerConnection::new(f.host.clone());
            let b = AppServerConnection::new(f.host.clone());
            initialize(&a).await;
            initialize(&b).await;
            let id = f.sessions[0].id.clone();
            let MethodResult::Sessions { sessions, .. } = call(
                &a,
                1,
                Method::SessionList {
                    query: None,
                    offset: 0,
                    limit: 32,
                },
            )
            .await
            else {
                panic!()
            };
            assert_eq!(sessions[0].id, id);
            let MethodResult::Deletion {
                result: Deletion::Preview { preview },
            } = call(
                &b,
                2,
                Method::SessionDeletePreview {
                    session_id: id.clone(),
                },
            )
            .await
            else {
                panic!()
            };
            if uncertain {
                f.manager
                    .sessions
                    .catalog
                    .lock()
                    .await
                    .arm_write_fault_after_rename();
            }
            let result = call(
                &b,
                3,
                Method::SessionDelete {
                    session_id: id.clone(),
                    expected_target_revision: preview.target_revision,
                },
            )
            .await;
            assert_eq!(
                matches!(
                    result,
                    MethodResult::Deletion {
                        result: Deletion::CommittedDurabilityUncertain { .. }
                    }
                ),
                uncertain
            );
            if !uncertain {
                assert!(matches!(
                    result,
                    MethodResult::Deletion {
                        result: Deletion::Deleted { .. }
                    }
                ));
            }
            let mut membership = false;
            let mut retired = false;
            while !membership || !retired {
                match a.next_notification().await.notification {
                    NotificationMethod::SummaryInvalidated {
                        session_id,
                        catalog_changed: true,
                    } => {
                        assert_eq!(session_id, id);
                        membership = true;
                    }
                    NotificationMethod::OwnershipRetired {
                        session_id,
                        retired_through,
                    } => {
                        assert_eq!(session_id, id);
                        assert_eq!(retired_through, sessions[0].ownership_generation);
                        retired = true;
                    }
                    _ => {}
                }
            }
            let MethodResult::Sessions { sessions, .. } = call(
                &a,
                4,
                Method::SessionList {
                    query: None,
                    offset: 0,
                    limit: 32,
                },
            )
            .await
            else {
                panic!()
            };
            assert_eq!(
                sessions,
                [] as [crate::app_server::thread_status::SessionSummary; 0]
            );
            f.close().await;
        }
    })
    .await;
}

#[tokio::test]
async fn human_message_activity_reorders_live_catalog_without_focus_or_rename_activity() {
    bounded(async {
        let f = Fixture::new().await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &f, 0).await;
        let before = f
            .manager
            .sessions
            .read_session_summary(&target.session_id)
            .await
            .unwrap()
            .updated_at;
        let completion = AttemptCompletion::capture(&f, &target);
        call(
            &connection,
            801,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: wire_text("activity moves this conversation"),
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        loop {
            if let NotificationMethod::SummaryInvalidated {
                session_id,
                catalog_changed: true,
            } = connection.next_notification().await.notification
                && session_id == target.session_id
            {
                break;
            }
        }
        let summary = f
            .manager
            .sessions
            .read_session_summary(&target.session_id)
            .await
            .unwrap();
        assert!(summary.updated_at > before);
        let MethodResult::Sessions { sessions, .. } = call(
            &connection,
            802,
            Method::SessionList {
                query: None,
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("list")
        };
        assert_eq!(sessions[0].id, target.session_id);
        f.manager
            .sessions
            .rename_session(&target.session_id, "renamed without activity")
            .await
            .unwrap();
        assert_eq!(
            f.manager
                .sessions
                .read_session_summary(&target.session_id)
                .await
                .unwrap()
                .updated_at,
            summary.updated_at
        );
        f.gates[0].release();
        completion.observed(&connection, &target).await;
        assert_eq!(
            f.manager
                .sessions
                .read_session_summary(&target.session_id)
                .await
                .unwrap()
                .updated_at,
            summary.updated_at
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_node_switch_commits_aba_ownership_and_coalesces_exact_retirements() {
    bounded(async {
        use crate::local_runtime::session::LineageSide;
        use crate::runtime::identity::MessageId;
        use rustx_session::Session;
        use rustx_transcript::message::content::TextBlock;
        use rustx_transcript::message::types::{
            InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
        };
        let f = Fixture::with_session_count(None, 1).await;
        let source = &f.sessions[0];
        let controller = f.manager.session_controller();
        let access = controller.acquire_session(&source.id, None).await.unwrap();
        let store =
            Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: MessageId::new("ownership-seed"),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "ownership seed".into(),
                })],
            }))
            .unwrap();
        let revision = store.load_head().unwrap().revision;
        drop(store);
        drop(access);
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let a1 = controller.read_session_summary(&source.id).await.unwrap();
        let target_a = attach(&connection, &f, 0).await;
        let MethodResult::SessionTransition {
            session: branch, ..
        } = call(
            &connection,
            8000,
            Method::SessionBranch {
                session_id: source.id.clone(),
                node_id: source.active_node.clone(),
                surface_revision: revision,
                boundary: CanonicalContentLocator::ByMessageId {
                    message_id: MessageId::new("ownership-seed"),
                },
                side: LineageSide::Before,
            },
        )
        .await
        else {
            panic!("branch committed")
        };
        let b = controller.read_session_summary(&source.id).await.unwrap();
        assert!(
            b.ownership_generation.parse::<u64>().unwrap()
                > a1.ownership_generation.parse::<u64>().unwrap()
        );
        call(
            &connection,
            8001,
            Method::SessionSwitchNode {
                target: target_a,
                node_id: branch.active_node,
            },
        )
        .await;
        assert_eq!(
            controller
                .read_session_summary(&source.id)
                .await
                .unwrap()
                .ownership_generation,
            b.ownership_generation
        );
        let target_b = attach(&connection, &f, 0).await;
        let MethodResult::Session {
            session: selected, ..
        } = call(
            &connection,
            8002,
            Method::SessionSwitchNode {
                target: target_b,
                node_id: source.active_node.clone(),
            },
        )
        .await
        else {
            panic!("selection committed")
        };
        assert_eq!(selected.active_node, source.active_node);
        let MethodResult::SessionSummary { summary: a2 } = call(
            &connection,
            8003,
            Method::SessionSummary {
                session_id: source.id.clone(),
            },
        )
        .await
        else {
            panic!("native ownership")
        };
        assert_eq!(a2.active_node, a1.active_node);
        assert!(
            a2.ownership_generation.parse::<u64>().unwrap()
                > b.ownership_generation.parse::<u64>().unwrap()
        );
        loop {
            if let NotificationMethod::OwnershipRetired {
                session_id,
                retired_through,
            } = connection.next_notification().await.notification
            {
                assert_eq!(session_id, source.id);
                assert_eq!(retired_through, b.ownership_generation);
                break;
            }
        }
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        connection.close();
        f.close().await;
    })
    .await;
}

async fn switch_fixture(
    f: &Fixture,
) -> (
    std::sync::Arc<AppServerConnection>,
    AttachmentTarget,
    crate::local_runtime::session::SessionSnapshot,
) {
    use crate::local_runtime::session::LineageSide;
    use crate::runtime::identity::MessageId;
    use rustx_session::Session;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    let source = &f.sessions[0];
    let controller = f.manager.session_controller();
    let access = controller.acquire_session(&source.id, None).await.unwrap();
    let store =
        Session::open(source.active_conversation_id.clone(), &access.database_path).unwrap();
    store
        .append_canonical(&MessageBlock::User(UserMessageBlock {
            id: MessageId::new("ownership-seed"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "ownership seed".into(),
            })],
        }))
        .unwrap();
    let revision = store.load_head().unwrap().revision;
    drop(store);
    drop(access);
    let connection = std::sync::Arc::new(AppServerConnection::new(f.host.clone()));
    initialize(&connection).await;
    let target_a = attach(&connection, f, 0).await;
    let MethodResult::SessionTransition {
        session: branch, ..
    } = call(
        &connection,
        8000,
        Method::SessionBranch {
            session_id: source.id.clone(),
            node_id: source.active_node.clone(),
            surface_revision: revision,
            boundary: CanonicalContentLocator::ByMessageId {
                message_id: MessageId::new("ownership-seed"),
            },
            side: LineageSide::Before,
        },
    )
    .await
    else {
        panic!("branch committed")
    };
    controller
        .set_current_node(&source.id, &source.active_node)
        .await
        .unwrap();
    (connection, target_a, branch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switch_residency_settlement_survives_failure_and_lost_acknowledgement() {
    bounded(async {
        use crate::local_runtime::session_runtime_manager::ResidencyState;
        use std::sync::atomic::Ordering;
        for outcome in ["success", "composition_failure", "lost_ack"] {
            let f = Fixture::with_session_count(None, 1).await;
            let (connection, target_a, branch) = switch_fixture(&f).await;
            let retiring = f.manager.probe(&target_a.conversation_id);
            let probe = f.manager.probe(&branch.active_conversation_id);
            retiring.before_shutdown.arm();
            probe.before_compose.arm();
            if outcome == "composition_failure" {
                probe.fail_compose_once.store(true, Ordering::SeqCst);
            }
            let pending = connection.clone();
            let original = target_a.clone();
            let node_id = branch.active_node.clone();
            let work = tokio::spawn(async move {
                pending
                    .handle_request(Request {
                        jsonrpc: JsonRpcVersion::V2,
                        id: RequestId::Integer(8100),
                        call: Method::SessionSwitchNode {
                            target: original,
                            node_id,
                        },
                    })
                    .await
            });
            retiring.before_shutdown.entered().await;
            assert_eq!(
                f.manager.residency(&target_a.conversation_id),
                ResidencyState::Unloading
            );
            assert_eq!(
                f.manager.residency(&branch.active_conversation_id),
                ResidencyState::Unloaded
            );
            assert_eq!(connection.attachment_counts(), (1, 0));
            assert_eq!(f.host.diagnostics().external_attachments, 1);
            assert_eq!(
                rejected(
                    &connection,
                    Method::TurnStart {
                        input_id: uuid::Uuid::new_v4().to_string(),
                        target: target_a.input_target(),
                        content: vec![UserInputBlock::Text(
                            rustx_transcript::message::content::TextBlock {
                                text: "must not execute".into()
                            }
                        )],
                    }
                )
                .await,
                ErrorData::StaleRuntime
            );
            if outcome == "lost_ack" {
                connection.close();
            }
            retiring.before_shutdown.release();
            let response = work.await.unwrap();
            let Response::Success(receipt) = response else {
                panic!("native switch selection receipt: {response:?}");
            };
            let MethodResult::Session { session, .. } = receipt.result else {
                panic!("native switch selection result");
            };
            assert_eq!(session.active_node, branch.active_node);
            assert_eq!(
                session.active_conversation_id,
                branch.active_conversation_id
            );
            assert_eq!(
                f.manager.residency(&target_a.conversation_id),
                ResidencyState::Unloaded
            );
            assert_eq!(
                f.manager.residency(&branch.active_conversation_id),
                ResidencyState::Unloaded
            );
            assert_eq!(
                probe.compositions.load(Ordering::SeqCst),
                0,
                "selection never composes a successor implicitly"
            );
            assert_eq!(connection.attachment_counts(), (0, 0));
            assert_eq!(f.host.diagnostics().external_attachments, 0);
            let inspector = AppServerConnection::new(f.host.clone());
            initialize(&inspector).await;
            let MethodResult::Session { session, .. } = call(
                &inspector,
                8101,
                Method::SessionRead {
                    session_id: branch.id.clone(),
                    browse: false,
                },
            )
            .await
            else {
                panic!("native selection");
            };
            assert_eq!(session.active_node, branch.active_node);
            assert_eq!(
                session.active_conversation_id,
                branch.active_conversation_id
            );
            if outcome != "lost_ack" {
                assert_eq!(
                    rejected(
                        &connection,
                        Method::SessionCheckpoint {
                            target: target_a.clone(),
                            trace_records: vec![]
                        }
                    )
                    .await,
                    ErrorData::StaleAttachment
                );
            }
            let attaching = inspector.clone();
            let selected = branch.clone();
            let preparation = tokio::spawn(async move {
                attaching
                    .handle_request(Request {
                        jsonrpc: JsonRpcVersion::V2,
                        id: RequestId::Integer(8103),
                        call: Method::SessionAttach {
                            thread_id: selected.active_conversation_id.clone(),
                        },
                    })
                    .await
            });
            probe.before_compose.entered().await;
            assert_eq!(
                f.manager.residency(&branch.active_conversation_id),
                ResidencyState::Loading
            );
            assert_eq!(inspector.attachment_counts(), (0, 1));
            probe.before_compose.release();
            let prepared = preparation.await.unwrap();
            if outcome == "composition_failure" {
                assert!(matches!(prepared, Response::Failure(_)), "{prepared:?}");
                assert_eq!(
                    f.manager.residency(&branch.active_conversation_id),
                    ResidencyState::Unloaded
                );
            } else {
                let Response::Success(receipt) = prepared else {
                    panic!("explicit successor attachment: {prepared:?}");
                };
                let MethodResult::Attached { target, .. } = receipt.result else {
                    panic!("explicit successor attachment result");
                };
                assert_eq!(target.conversation_id, branch.active_conversation_id);
                assert_eq!(
                    f.manager.residency(&branch.active_conversation_id),
                    ResidencyState::Loaded
                );
                call(&inspector, 8104, Method::SessionDetach { target }).await;
            }
            assert_eq!(probe.compositions.load(Ordering::SeqCst), 1);
            assert_eq!(inspector.attachment_counts(), (0, 0));
            assert_eq!(f.host.diagnostics().external_attachments, 0);
            let selected = f
                .manager
                .session_controller()
                .read_session_summary(&branch.id)
                .await
                .unwrap();
            assert_eq!(
                selected.active_node, branch.active_node,
                "failed composition cannot restore A"
            );
            let target_b = attach(&inspector, &f, 0).await;
            assert_eq!(target_b.conversation_id, branch.active_conversation_id);
            assert_eq!(inspector.attachment_counts(), (1, 0));
            assert_eq!(f.host.diagnostics().external_attachments, 1);
            call(&inspector, 8102, Method::SessionDetach { target: target_b }).await;
            assert_eq!(f.host.diagnostics().external_attachments, 0);
            assert_eq!(
                f.manager.residency(&branch.active_conversation_id),
                ResidencyState::Loaded
            );
            assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
            inspector.close();
            connection.close();
            f.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exact_node_read_retains_origin_and_never_selects_or_composes() {
    bounded(async {
        use crate::local_runtime::session::{LineageSide, SessionNodeId};
        use crate::local_runtime::session::observation::SessionNodeOriginObservation as SessionNodeOrigin;
        use crate::runtime::identity::MessageId;
        let f = Fixture::new().await;
        let (connection, target, branch) = switch_fixture(&f).await;
        let source = &f.sessions[0];
        f.manager.session_controller().set_current_node(&source.id, &branch.active_node).await.unwrap();
        let MethodResult::Node { node: root } = call(&connection, 8200, Method::SessionNode { session_id: source.id.clone(), node_id: source.active_node.clone() }).await else { panic!("exact root") };
        assert_eq!(root.id, source.active_node);
        assert_eq!(root.conversation_id, source.active_conversation_id);
        assert_eq!(root.origin, SessionNodeOrigin::New);
        let MethodResult::Node { node } = call(&connection, 8201, Method::SessionNode { session_id: source.id.clone(), node_id: branch.active_node.clone() }).await else { panic!("exact fork") };
        assert!(matches!(node.origin, SessionNodeOrigin::Fork { source_session, source_node, source_message, side: LineageSide::Before, .. } if source_session == source.id && source_node == source.active_node && source_message == Some(MessageId::new("ownership-seed"))));
        let missing = SessionNodeId::generate();
        assert_eq!(rejected(&connection, Method::SessionNode { session_id: source.id.clone(), node_id: missing.clone() }).await, ErrorData::UnknownNode { session_id: source.id.clone(), node_id: missing });
        assert_eq!(rejected(&connection, Method::SessionNode { session_id: f.sessions[1].id.clone(), node_id: root.id }).await, ErrorData::UnknownNode { session_id: f.sessions[1].id.clone(), node_id: source.active_node.clone() });
        assert_eq!(f.manager.session_controller().read_session(&source.id).await.unwrap().active_node, branch.active_node);
        assert_eq!(connection.attachment_counts(), (1, 0));
        assert_eq!(f.manager.probe(&branch.active_conversation_id).compositions.load(std::sync::atomic::Ordering::SeqCst), 0);
        let MethodResult::Tree { nodes, .. } = call(&connection, 8202, Method::SessionTree { session_id: source.id.clone(), offset: 0, limit: 32 }).await else { panic!("tree") };
        assert_eq!(nodes.len(), 2);
        let MethodResult::SessionHistory { window, .. } = call(&connection, 8205, Method::SessionHistory {
            statistics: false,
            session_id: target.session_id.clone(), node_id: Some(source.active_node.clone()), at: rustx_session::reading::ConversationWindowAt::Message { id: MessageId::new("ownership-seed"), cut: None }, limit: 1,
        }).await else { panic!("exact Message through matching peers") };
        assert_eq!(window.target_cursor.unwrap().get(), 1);
        assert!(window.target.is_none());
        assert_eq!(window.page.entries.len(), 1);
        let MethodResult::Boundaries { surface_revision, .. } = call(&connection, 8206, Method::SessionBoundaries { target: target.clone(), offset: 0, limit: 32 }).await else { panic!("cut") };
        let MethodResult::SessionTransition { session: inherited, .. } = call(&connection, 8207, Method::SessionFork {
            numbered_title: false,
            correlation: uuid::Uuid::new_v4().to_string(),
            session_id: source.id.clone(), node_id: Some(source.active_node.clone()), surface_revision, boundary: CanonicalContentLocator::ByMessageId {message_id:MessageId::new("ownership-seed")}, side: LineageSide::Before,
        }).await else { panic!("inherited lineage") };
        let MethodResult::SessionHistory { window, .. } = call(&connection, 8208, Method::SessionHistory {
            statistics: false,
            session_id: inherited.id, node_id: Some(inherited.active_node), at: rustx_session::reading::ConversationWindowAt::Latest, limit: 1,
        }).await else { panic!("inherited boundary through matching peers") };
        assert_eq!(window.page.inherited_through.unwrap().get(), 0);
        call(&connection, 8203, Method::SessionDetach { target }).await;
        let MethodResult::Node { node } = call(&connection, 8204, Method::SessionNode { session_id: source.id.clone(), node_id: branch.active_node.clone() }).await else { panic!("unattached read") };
        assert_eq!(node.conversation_id, branch.active_conversation_id);
        assert_eq!(connection.attachment_counts(), (0, 0));
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_identity_tools_names_archive_and_unarchive_remain_native_metadata() {
    bounded(async {
        let f = Fixture::with_session_count(None, 0).await;
        let first = AppServerConnection::new(f.host.clone());
        let second = AppServerConnection::new(f.host.clone());
        initialize(&first).await; initialize(&second).await;
        let tools = vec![crate::tools::host::HostToolDefinition {
            output_schema: None,namespace:Some("business".into()),name:"lookup".into(),description:"Look up an application record".into(),permissions: None,
            input_schema:serde_json::json!({"type":"object","properties":{},"additionalProperties":false})}];
        let MethodResult::SessionTransition {thread,session,..} = call(&first,100,Method::SessionCreate {input_references: None,dynamic_tools:tools.clone().into(),settings:crate::local_runtime::session::SessionPersistentState {session_config: None,session_resources: None,cwd:f.workspaces[0].clone(),model:None}}).await else {panic!("Thread creation")};
        assert_eq!(thread.id,session.active_conversation_id); assert_eq!(thread.node_id,session.active_node); assert_eq!(thread.dynamic_tools.count,tools.len());
        let MethodResult::Attached {target:a,..}=call(&first,101,Method::SessionAttach {thread_id:thread.id.clone()}).await else {panic!("resume")};
        let MethodResult::Attached {target:b,..}=call(&second,102,Method::SessionAttach {thread_id:thread.id.clone()}).await else {panic!("shared resume")};
        assert_eq!(a.runtime_incarnation,b.runtime_incarnation); assert_ne!(a.attachment_id,b.attachment_id);
        let MethodResult::Thread {thread:renamed}=call(&second,103,Method::ThreadName {thread_id:thread.id.clone(),name:Some("Renamed native Thread".into())}).await else {panic!("rename")};
        assert_eq!(renamed.id,thread.id);
        let MethodResult::Thread {thread:archived}=call(&second,104,Method::ThreadArchive {thread_id:thread.id.clone()}).await else {panic!("archive")};
        assert!(archived.archived);
        assert!(matches!(f.manager.residency(&thread.id),crate::local_runtime::session_runtime_manager::ResidencyState::Unloaded));
        assert_eq!(rejected(&first,Method::SessionAttach {thread_id:thread.id.clone()}).await,ErrorData::InvalidParams,"one connection still owns its retired route until detached");
        call(&first,105,Method::SessionDetach {target:a.clone()}).await;
        assert_eq!(rejected(&first,Method::SessionAttach {thread_id:thread.id.clone()}).await,ErrorData::OperationFailed);
        let MethodResult::Threads {data,..}=call(&first,107,Method::ThreadList {offset:0,limit:32,archived:true}).await else {panic!("archived list")};assert_eq!(data.len(),1);assert_eq!(data[0].id,thread.id);
        let MethodResult::Thread {thread:restored}=call(&first,108,Method::ThreadUnarchive {thread_id:thread.id.clone()}).await else {panic!("unarchive")};assert!(!restored.archived);assert_eq!(restored.name,renamed.name);assert_eq!(restored.dynamic_tools,thread.dynamic_tools);
        let MethodResult::Attached {target:next,..}=call(&first,109,Method::SessionAttach {thread_id:thread.id.clone()}).await else {panic!("resume restored Thread")};assert_ne!(next.runtime_incarnation,a.runtime_incarnation);assert_eq!(next.conversation_id,thread.id);
        {
            use {crate::tools::host::HostToolDispatcher, rustx_transcript::tools::types::{ToolInvocation, ToolInvocationMode, ToolExecutionStatus}};
            use {crate::runtime::identity::{AttemptId, ToolCallId, ToolId}, rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation}, rustx_transcript::runtime::types::CancellationReason};
            use futures_util::FutureExt;
            let attempt=AttemptId::new("incarnation-probe");
            let invocation=ToolInvocation {id:rustx_transcript::tools::types::ToolInvocationId::Agent{call_id:ToolCallId::new("incarnation-probe")},tool_id:ToolId::new("probe"),tool_name:"lookup".into(),mode:ToolInvocationMode::Foreground,arguments:serde_json::json!({})};
            let directory=tempfile::tempdir().unwrap();
            let artifacts=crate::tools::ArtifactStore::new(thread.id.clone(),directory.path()).unwrap();
            let mut operation=f.host.callbacks().call(&artifacts,&attempt,&tools[0],invocation,ExecutionCancellation::detached(CancellationSignal::new(),CancellationReason::UserRequested),None);
            assert!(futures_util::poll!(&mut operation).is_pending());
            let Some(ServerMessage::Request(request))=first.next_server_message().await else {panic!("new native incarnation receives callback")};
            assert!(second.next_server_message().now_or_never().is_none(),"retired native subscription cannot receive new-incarnation calls even before Closed delivery");
            let response=serde_json::to_string(&ClientReply::Success(ClientSuccess{jsonrpc:JsonRpcVersion::V2,id:request.id,result:serde_json::json!({"success":true,"contentItems":[]})})).unwrap();
            assert!(second.handle_json(&response).await.is_none());
            assert!(futures_util::poll!(&mut operation).is_pending(),"old native subscription cannot claim a known new request ID");
            assert!(first.handle_json(&response).await.is_none());
            assert!(matches!(operation.await.status,ToolExecutionStatus::Success));
        }
        call(&second,106,Method::SessionDetach {target:b}).await;
        let controller=crate::runtime::local_storage::ProductRoot::existing(&f.archive_root).unwrap();let persisted=crate::local_runtime::session::SessionCatalog::read_under_guard(&controller).unwrap().unwrap().thread(&thread.id).unwrap();assert_eq!(persisted.id,restored.id);assert_eq!(persisted.name,restored.name);assert_eq!(persisted.archived,restored.archived);assert_eq!(persisted.dynamic_tools,tools);
        first.close(); second.close(); f.manager.unload(&thread.id).await.unwrap(); f.close().await;
    }).await;
}

#[tokio::test]
async fn direct_send_survives_the_waiter_and_lookup_never_loads_a_session() {
    bounded(async {
        let f = Fixture::new().await;
        let active = &f.sessions[0];
        let target = SessionInputTarget {
            session_id: active.id.clone(),
            node_id: active.active_node.clone(),
            conversation_id: active.active_conversation_id.clone(),
        };
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let send = |target| Method::TurnStart {
            input_id: "detached-input".into(),
            target,
            content: wire_text("request-A"),
        };
        let lookup = || Method::InboundSubmissionLookup {
            input_id: "detached-input".into(),
            target: target.clone(),
        };
        assert!(matches!(call(&connection, 2, lookup()).await, MethodResult::InboundSubmission { acceptance: None, gate: None }));
        assert_eq!(rejected(&connection, send(SessionInputTarget {
            session_id: f.sessions[1].id.clone(),
            ..target.clone()
        })).await, ErrorData::StaleAttachment);
        assert!(f.manager.is_empty());

        let probe = f.manager.probe(&target.conversation_id);
        probe.before_operation.arm();
        let client = connection.clone();
        let request = send(target.clone());
        let waiter = tokio::spawn(async move { call(&client, 3, request).await });
        probe.before_operation.entered().await;
        connection.close();
        waiter.abort();
        probe.before_operation.release();
        f.gates[0].wait_entered().await;
        assert_eq!(f.provider.request_bodies().len(), 1);

        let observer = AppServerConnection::new(f.host.clone());
        initialize(&observer).await;
        let MethodResult::InboundSubmission {acceptance:Some(receipt), ..} = call(&observer, 4, lookup()).await else {panic!("accepted input must be recoverable");};
        f.gates[0].release();
        f.manager.unload(&target.conversation_id).await.unwrap();
        assert!(matches!(call(&observer, 5, lookup()).await, MethodResult::InboundSubmission {acceptance:Some(recovered), ..} if recovered == receipt));
        assert!(f.manager.is_empty());
        assert_eq!(f.provider.request_bodies().len(),1);
        observer.close();
        f.close().await;
    }).await;
}
