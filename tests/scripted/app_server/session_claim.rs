#![allow(clippy::too_many_lines)]
use super::*;
use crate::durable::CanonicalStore;

async fn seed_branch(
    f: &Fixture,
) -> (
    crate::conversation::SurfaceRevision,
    crate::runtime::identity::MessageId,
) {
    use crate::message::types::{InboundKind, MessageBlock, UserMessageBlock, UserSource};
    let a = &f.sessions[0];
    let access = f
        .manager
        .sessions
        .acquire_session(&a.id, None)
        .await
        .unwrap();
    let store = crate::durable::SqliteConversationStore::open(
        a.active_conversation_id.clone(),
        &access.database_path,
    )
    .unwrap();
    let boundary = crate::runtime::identity::MessageId::new("branch-boundary");
    store
        .append_canonical(&MessageBlock::User(UserMessageBlock {
            id: boundary.clone(),
            content: input("branch seed"),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }))
        .unwrap();
    let revision = store.load_head().unwrap().revision;
    (revision, boundary)
}

pub(super) async fn second_node(f: &Fixture) -> SessionSnapshot {
    let a = &f.sessions[0];
    let (revision, boundary) = seed_branch(f).await;
    let branch = f
        .manager
        .sessions
        .branch_session_node(&a.id, &a.active_node, revision, &boundary)
        .await
        .unwrap()
        .session;
    f.manager
        .sessions
        .set_current_node(&a.id, &a.active_node)
        .await
        .unwrap();
    branch
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_node_routes_compose_the_routed_lineage_without_publishing_focus() {
    bounded(async {
        let f = Fixture::new().await;
        let branch = second_node(&f).await;
        let a = f.sessions[0].clone();
        assert_eq!(branch.id, a.id);
        assert_ne!(branch.active_node, a.active_node);
        let catalog = f.archive_root.join("sessions/catalog.json");
        let default = f.manager.sessions.read_session(&a.id).await.unwrap();
        assert_eq!(default.active_node, a.active_node);
        let mut settled_bytes = None;
        for (node, expected) in [
            (Some(&branch.active_node), &branch.active_conversation_id),
            (Some(&a.active_node), &a.active_conversation_id),
            (Some(&branch.active_node), &branch.active_conversation_id),
            (None, &a.active_conversation_id),
        ] {
            let loaded = f.manager.load(&a.id, node).await.unwrap();
            assert_eq!(loaded.conversation_id(), expected);
            f.manager.unload(loaded.conversation_id()).await.unwrap();
            assert_eq!(
                f.manager
                    .sessions
                    .read_session(&a.id)
                    .await
                    .unwrap()
                    .active_node,
                default.active_node,
                "a routed load never moves the durable default node"
            );
            let bytes = std::fs::read(&catalog).unwrap();
            if let Some(settled) = &settled_bytes {
                assert_eq!(&bytes, settled, "a routed load wrote the catalog");
            }
            settled_bytes = Some(bytes);
        }
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_loads_never_manufacture_a_projection_for_an_unrenderable_root_subject() {
    bounded(async {
        use crate::message::types::{
            InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
        };
        let user = |id: &str, content: Vec<UserContentBlock>| {
            MessageBlock::User(UserMessageBlock {
                id: crate::runtime::identity::MessageId::new(id),
                content,
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            })
        };
        let f = Fixture::with_session_count(None, 1).await;
        let sessions = &f.manager.sessions;
        let session = f.sessions[0].clone();
        let later = crate::runtime::identity::MessageId::new("later-root-text");
        let revision = {
            let access = sessions.acquire_session(&session.id, None).await.unwrap();
            let store = crate::durable::SqliteConversationStore::open(
                session.active_conversation_id.clone(),
                &access.database_path,
            )
            .unwrap();
            let artifacts = crate::tools::ArtifactStore::new(
                session.active_conversation_id.clone(),
                &access.allocation_path,
            )
            .unwrap();
            let mut png = Vec::new();
            png::Encoder::new(&mut png, 1, 1)
                .write_header()
                .unwrap()
                .write_image_data(&[0])
                .unwrap();
            let artifact_id = artifacts.put_bounded(&png).unwrap();
            store
                .append_canonical(&user(
                    "unrenderable-first",
                    vec![UserContentBlock::Image(
                        crate::message::content::ImageReference {
                            artifact_id,
                            alt: None,
                        },
                    )],
                ))
                .unwrap();
            store
                .append_canonical(&user("later-root-text", input("a later root message")))
                .unwrap();
            store.load_head().unwrap().revision
        };
        let branch_node = sessions
            .branch_session_node(&session.id, &session.active_node, revision, &later)
            .await
            .unwrap()
            .session
            .active_node;
        {
            let access = sessions
                .acquire_session(&session.id, Some(&branch_node))
                .await
                .unwrap();
            crate::durable::SqliteConversationStore::open(
                access.node.conversation_id.clone(),
                &access.database_path,
            )
            .unwrap()
            .append_canonical(&user(
                "branch-text",
                input("branch text is not the subject"),
            ))
            .unwrap();
        }
        sessions
            .set_current_node(&session.id, &session.active_node)
            .await
            .unwrap();
        let catalog = f.archive_root.join("sessions/catalog.json");
        let bytes = std::fs::read(&catalog).unwrap();
        for node in [Some(&branch_node), None] {
            let loaded = f.manager.load(&session.id, node).await.unwrap();
            assert!(
                crate::local_runtime::session_display_projection::display_projection_probe(
                    &session.id
                )
                .is_none(),
                "a settled None is never re-armed, on the root or on a branch"
            );
            f.manager.unload(loaded.conversation_id()).await.unwrap();
            assert_eq!(
                std::fs::read(&catalog).unwrap(),
                bytes,
                "an unrenderable subject writes nothing at all"
            );
        }
        assert_eq!(
            sessions
                .read_session_summary(&session.id)
                .await
                .unwrap()
                .preview,
            None
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_claim_excludes_other_nodes_through_loading_loaded_and_unloading() {
    bounded(async {
        let f = Fixture::new().await;
        let branch = second_node(&f).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        let other = f.manager.probe(&branch.active_conversation_id);
        probe.before_compose.arm();
        let loading = f.load(0);
        probe.before_compose.entered().await;
        let expected = RuntimeManagerError::SessionAlreadyResident {
            session_id: branch.id.clone(),
            resident_conversation: id.clone(),
            requested_conversation: branch.active_conversation_id.clone(),
        };
        assert_eq!(
            f.manager
                .load(&branch.id, Some(&branch.active_node))
                .await
                .unwrap_err(),
            expected
        );
        probe.before_compose.release();
        let a = loading.await.unwrap().unwrap();
        let b = f.load(1).await.unwrap().unwrap();
        let live_b = b.inspect_runtime().unwrap();
        b.client().submit_inbound(input("request-B")).await.unwrap();
        f.gates[1].wait_entered().await;
        assert_eq!(
            f.manager
                .load(&branch.id, Some(&branch.active_node))
                .await
                .unwrap_err(),
            expected
        );
        assert_eq!(
            f.manager
                .replace(&branch.id, Some(&branch.active_node))
                .await
                .unwrap_err(),
            expected
        );
        assert!(f.manager.is_current(&id, a.incarnation_id()));
        assert!(
            f.manager
                .is_current(b.conversation_id(), b.incarnation_id())
        );
        assert!(live_b.has_current_attempt());
        probe.before_shutdown.arm();
        let manager = f.manager.clone();
        let unloading_id = id.clone();
        let unloading = tokio::spawn(async move { manager.unload(&unloading_id).await });
        probe.before_shutdown.entered().await;
        assert_eq!(
            f.manager
                .load(&branch.id, Some(&branch.active_node))
                .await
                .unwrap_err(),
            expected
        );
        assert_eq!(other.compositions.load(Ordering::SeqCst), 0);
        probe.before_shutdown.release();
        unloading.await.unwrap().unwrap();
        let second = f
            .manager
            .load(&branch.id, Some(&branch.active_node))
            .await
            .unwrap();
        assert_eq!(other.compositions.load(Ordering::SeqCst), 1);
        assert!(
            f.manager
                .is_current(second.conversation_id(), second.incarnation_id())
        );
        assert_eq!(f.manager.residency(&id), ResidencyState::Unloaded);
        let done = live_b.settlement_signal().notified();
        f.gates[1].release();
        done.await;
        assert!(
            f.manager
                .is_current(b.conversation_id(), b.incarnation_id())
        );
        f.manager.unload(second.conversation_id()).await.unwrap();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retained_client_and_identity_cannot_keep_unloaded_allocation_alive() {
    bounded(async {
        use crate::local_runtime::session::deletion::SessionDeleteResult;
        let f = Fixture::with_session_count(None, 1).await;
        let identity = f.load(0).await.unwrap().unwrap();
        let client = identity.client();
        client.checkpoint().unwrap();
        let weak = identity.inspect_runtime().unwrap().weak_inner();
        f.manager.unload(identity.conversation_id()).await.unwrap();
        assert_eq!(
            f.manager.residency(identity.conversation_id()),
            ResidencyState::Unloaded
        );
        assert!(weak.upgrade().is_none());
        let SessionDeleteResult::Preview { preview } =
            f.manager.sessions.delete_preview(&f.sessions[0].id).await
        else {
            panic!("stale handles must not retain allocation")
        };
        assert!(matches!(
            f.manager
                .sessions
                .delete_session(&f.sessions[0].id, &preview.target_revision)
                .await
                .unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        assert_eq!(
            client.submit_inbound(input("stale")).await.unwrap_err(),
            RuntimeManagerError::StaleIncarnation
        );
        assert_eq!(
            identity.client().checkpoint().unwrap_err(),
            RuntimeManagerError::StaleIncarnation
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_attachment_subscription_and_endpoint_do_not_own_residency() {
    Box::pin(bounded(async {
        use crate::runtime_client::host::EventDelivery;
        use crate::runtime_client::{RequestId, RuntimeClientError, RuntimeClientRequest};
        let f = Fixture::with_session_count(None, 1).await;
        let identity = f.load(0).await.unwrap().unwrap();
        let client = identity.client();
        let attachment = client.attach().unwrap().0;
        let checkpoint = attachment.checkpoint().unwrap();
        let subscription = attachment.subscribe_events(checkpoint.cursor).unwrap();
        let (endpoint, weak_host) = {
            let resident = identity.resident.upgrade().unwrap();
            let composition = resident.composition.lock().unwrap();
            let host = composition.as_ref().unwrap().host();
            (host.endpoint(), host.weak_inner())
        };
        let weak_runtime = identity.inspect_runtime().unwrap().weak_inner();
        f.manager.unload(identity.conversation_id()).await.unwrap();
        assert!(
            weak_host.upgrade().is_none(),
            "passive handles retain no host"
        );
        assert!(
            weak_runtime.upgrade().is_none(),
            "runtime resources released"
        );
        assert!(
            matches!(
                f.manager.sessions.delete_preview(&f.sessions[0].id).await,
                crate::local_runtime::session::deletion::SessionDeleteResult::Preview { .. }
            ),
            "native destructive preflight proves allocation access was released"
        );
        assert_eq!(subscription.next().await, EventDelivery::Closed);
        assert_eq!(
            attachment
                .handle_request(RuntimeClientRequest::CheckpointGet {
                    id: RequestId::new(1),
                })
                .error,
            Some(RuntimeClientError::NotAttached)
        );
        let replacement = f.load(0).await.unwrap().unwrap();
        assert_ne!(identity.incarnation_id(), replacement.incarnation_id());
        assert_eq!(
            client.validate(),
            Err(RuntimeManagerError::StaleIncarnation)
        );
        assert_eq!(subscription.try_next(), EventDelivery::Closed);
        assert_eq!(
            endpoint
                .handle_request(RuntimeClientRequest::Initialize {
                    id: RequestId::new(2),
                    protocol_version: crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
                })
                .error,
            Some(RuntimeClientError::NotAttached)
        );
        let _new_attachment = replacement.client().attach().unwrap().0;
        f.manager
            .unload(replacement.conversation_id())
            .await
            .unwrap();
        f.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_claim_survives_replacement_handoff_and_clears_on_failed_loading() {
    bounded(async {
        let f = Fixture::new().await;
        let branch = second_node(&f).await;
        let a = f.load(0).await.unwrap().unwrap();
        let probe = f.manager.probe(a.conversation_id());
        probe.before_compose.arm();
        probe.panic_once.store(true, Ordering::SeqCst);
        let manager = f.manager.clone();
        let session = f.sessions[0].id.clone();
        let replacement = tokio::spawn(async move { manager.replace(&session, None).await });
        probe.before_compose.entered().await;
        assert_eq!(
            f.manager.residency(a.conversation_id()),
            ResidencyState::Loading
        );
        assert!(a.inspect_runtime().is_none());
        assert!(matches!(
            f.manager.load(&branch.id, Some(&branch.active_node)).await,
            Err(RuntimeManagerError::SessionAlreadyResident { .. })
        ));
        probe.before_compose.release();
        assert!(replacement.await.unwrap().is_err());
        assert_eq!(
            f.manager.residency(a.conversation_id()),
            ResidencyState::Unloaded
        );
        let second = f
            .manager
            .load(&branch.id, Some(&branch.active_node))
            .await
            .unwrap();
        f.manager.unload(second.conversation_id()).await.unwrap();
        f.close().await;
    })
    .await;
}

fn pending_execution(f: &Fixture, session: &SessionId) -> bool {
    rustx_execution_server::RecoveryFence::session_pending(
        &f.archive_root,
        &rustx_execution_protocol::SessionId::new(session.as_str()),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_resume_closes_rejected_contexts_and_allows_same_session_retry() {
    Box::pin(bounded(async {
        let f = Fixture::with_session_count(None, 16).await;
        let invalid = f.workspaces[0].join("rustx.toml");
        let valid = std::fs::read(&invalid).unwrap();
        std::fs::write(&invalid, "[environment\n").unwrap();
        for session in f.sessions.iter().step_by(2) {
            let failure = f.manager.load(&session.id, None).await.unwrap_err();
            assert!(failure.to_string().contains("rustx.toml"), "{failure}");
            assert!(
                f.manager
                    .execution
                    .configuration_endpoint(&session.id)
                    .unwrap()
                    .is_none()
            );
            assert!(!pending_execution(&f, &session.id));
            assert!(
                !f.manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()
                    .contains_key(&session.id)
            );
        }
        let healthy = f
            .manager
            .create_session(SessionPersistentState::from_input(
                &SessionConfigInput::new(f.workspaces[1].clone()),
            ))
            .await
            .unwrap();
        assert!(
            f.manager
                .execution_endpoint(&healthy.session.id)
                .unwrap()
                .control()
                .is_some()
        );

        std::fs::write(&invalid, valid).unwrap();
        let original = &f.sessions[0];
        let resumed = f.manager.load(&original.id, None).await.unwrap();
        assert_eq!(resumed.conversation_id(), &original.active_conversation_id);
        assert!(
            f.manager
                .execution_endpoint(&original.id)
                .unwrap()
                .control()
                .is_some()
        );
        assert_eq!(f.provider.request_bodies(), Vec::<String>::new());
        assert_eq!(f.host.drain().await, Vec::<String>::new());
        f.manager.join_local_sessions().await;
        f.manager.shutdown_workspace_machine().await.unwrap();
        assert!(!pending_execution(&f, &original.id));
        assert!(!pending_execution(&f, &healthy.session.id));
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_resume_shares_client_admission_across_cold_nodes() {
    Box::pin(bounded(async {
        for reject in [true, false] {
            let f = Fixture::with_session_count(None, 1).await;
            let branch = second_node(&f).await;
            let root = &f.sessions[0];
            let (entered, waiting) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            f.manager.configuration.test_hooks.insert(
                "before_resumed_client_preparation",
                move || {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                },
            );
            let root_probe = f.manager.probe(&root.active_conversation_id);
            root_probe.before_recovery_inspection.arm();
            if reject {
                f.manager
                    .configuration
                    .test_hooks
                    .fail_once("after_initial_runtime_configuration");
            }
            let loading = f.load(0);
            waiting.await.unwrap();
            assert!(
                f.manager
                    .execution
                    .configuration_endpoint(&root.id)
                    .unwrap_err()
                    .to_string()
                    .contains("preparation in progress")
            );
            let contender = f.manager.probe(&branch.active_conversation_id);
            let start_branch = || {
                let manager = f.manager.clone();
                let session = branch.id.clone();
                let node = branch.active_node.clone();
                tokio::spawn(async move { manager.load(&session, Some(&node)).await })
            };
            let early = start_branch();
            contender.joined(1).await;
            release.send(()).unwrap();
            root_probe.before_recovery_inspection.entered().await;
            let provisional = f.manager.execution_endpoint(&root.id).unwrap();
            let pair = provisional.control().expect("real provisional Client");
            assert!(
                !f.manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()
                    .contains_key(&root.id)
            );
            let later = start_branch();
            contender.joined(2).await;
            root_probe.before_recovery_inspection.release();
            let first = loading.await.unwrap();
            let early = early.await.unwrap().unwrap_err();
            let later = later.await.unwrap().unwrap_err();
            if reject {
                let failure = first.unwrap_err();
                assert!(
                    failure
                        .to_string()
                        .contains("injected composition failure after configuration"),
                    "{failure}"
                );
                assert_eq!(early, failure);
                assert_eq!(later, failure);
                assert!(provisional.control().is_none());
                assert!(
                    f.manager
                        .execution
                        .configuration_endpoint(&root.id)
                        .unwrap()
                        .is_none()
                );
                assert!(!pending_execution(&f, &root.id));
                assert!(
                    !f.manager
                        .sessions
                        .configuration_bindings
                        .lock()
                        .unwrap()
                        .contains_key(&root.id)
                );
            } else {
                let first = first.unwrap();
                let expected = RuntimeManagerError::SessionAlreadyResident {
                    session_id: root.id.clone(),
                    resident_conversation: root.active_conversation_id.clone(),
                    requested_conversation: branch.active_conversation_id.clone(),
                };
                assert_eq!(early, expected);
                assert_eq!(later, expected);
                let assert_same_client = || {
                    let endpoint = f.manager.execution_endpoint(&root.id).unwrap();
                    assert!(Arc::ptr_eq(&provisional, &endpoint));
                    assert!(endpoint.control().unwrap().same_pair(&pair));
                };
                assert_same_client();
                f.manager.unload(first.conversation_id()).await.unwrap();
                f.manager
                    .configuration
                    .test_hooks
                    .fail_once("after_initial_runtime_configuration");
                let failure = start_branch().await.unwrap().unwrap_err();
                assert!(
                    failure.to_string().contains("injected composition failure"),
                    "{failure}"
                );
                assert_same_client();
                assert_eq!(
                    f.load(0).await.unwrap().unwrap().conversation_id(),
                    first.conversation_id()
                );
                assert_same_client();
            }
            assert_eq!(f.provider.request_bodies(), Vec::<String>::new());
            assert_eq!(f.host.drain().await, Vec::<String>::new());
            f.manager.join_local_sessions().await;
            f.manager.shutdown_workspace_machine().await.unwrap();
            assert!(!pending_execution(&f, &root.id));
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_resume_with_disconnected_pair_refuses_publication() {
    Box::pin(bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let session = &f.sessions[0];
        let probe = f.manager.probe(&session.active_conversation_id);
        probe.before_resident_publication.arm();
        let loading = f.load(0);
        probe.before_resident_publication.entered().await;
        let endpoint = f.manager.execution_endpoint(&session.id).unwrap();
        assert!(endpoint.control().is_some());
        endpoint.cut_pair();
        probe.before_resident_publication.release();
        let failure = loading.await.unwrap().unwrap_err();
        assert!(
            failure
                .to_string()
                .contains("the Session execution context is unavailable"),
            "{failure}"
        );
        assert!(endpoint.control().is_none());
        assert_eq!(f.provider.request_bodies(), Vec::<String>::new());
        let _ = f.host.drain().await;
        f.manager.join_local_sessions().await;
        let _ = f.manager.shutdown_workspace_machine().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removed_registration_closes_session_context_and_catalog_access() {
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{
            ErrorData, JsonRpcVersion, Method, MethodResult, Request, RequestId, Response,
            WorkspaceCatalogAuthority,
        },
    };
    use crate::local_runtime::configuration::settings::SourceTarget;
    let f = Fixture::with_session_count(None, 1).await;
    let session = &f.sessions[0].id;
    let workspace = &f.workspaces[0];
    let row = f.manager.require_registered_workspace(workspace).unwrap();
    let skill = workspace.join(".agents/skills/registered-guide");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), b"---\nname: registered-guide\ndescription: Workspace guide.\n---\nWorkspace instructions.\n").unwrap();
    let runtime = f.load(0).await.unwrap().unwrap();
    let endpoint = f.manager.execution_endpoint(session).unwrap();
    f.manager.unload(runtime.conversation_id()).await.unwrap();
    f.manager.remove_workspace(row.id).await.unwrap();
    assert!(endpoint.control().is_none());
    let connection = AppServerConnection::new(f.host.clone());
    super::protocol::initialize(&connection).await;
    let list = |execution_session| Method::SkillsList {
        target: SourceTarget::Workspace {
            directory: workspace.clone(),
        },
        execution_session,
        offset: 0,
        limit: 32,
        expected_revision: None,
    };
    for execution_session in [None, Some(session.clone())] {
        let Response::Failure(failure) = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(60),
                call: list(execution_session),
            })
            .await
        else {
            panic!("removed Workspace has no catalog authority");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));
    }
    f.manager
        .register_workspace(
            workspace.clone(),
            None,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    let MethodResult::Skills { page, authority } =
        super::protocol::call(&connection, 61, list(None)).await
    else {
        panic!("the shared Client reads the re-registered Workspace");
    };
    assert_eq!(authority, WorkspaceCatalogAuthority::Client);
    assert_eq!(page.data[0].catalog.name, "registered-guide");
    f.close().await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeCut {
    Reservation,
    CapturedConfiguration,
    BeforeComposition,
    Prepared,
    Activated,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_resume_drain_cancels_every_admission_phase_and_settles_cleanly() {
    Box::pin(bounded(async {
        for cut in [
            ResumeCut::Reservation,
            ResumeCut::CapturedConfiguration,
            ResumeCut::BeforeComposition,
            ResumeCut::Prepared,
            ResumeCut::Activated,
        ] {
            let f = Fixture::with_session_count(None, 1).await;
            let session = &f.sessions[0];
            let id = &session.active_conversation_id;
            let probe = f.manager.probe(id);
            let gate = match cut {
                ResumeCut::Reservation | ResumeCut::CapturedConfiguration => None,
                ResumeCut::BeforeComposition => Some(&probe.before_recovery_inspection),
                ResumeCut::Prepared => Some(&probe.before_prepared_admission),
                ResumeCut::Activated => Some(&probe.before_resident_publication),
            };
            let hook = match cut {
                ResumeCut::Reservation => Some("before_resumed_client_preparation"),
                ResumeCut::CapturedConfiguration => Some("before_bound_initial_publication"),
                _ => None,
            };
            let capture_pause = hook.map(|hook| {
                let (entered, waiting) = tokio::sync::oneshot::channel();
                let (release, released) = std::sync::mpsc::channel();
                f.manager.configuration.test_hooks.insert(hook, move || {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                });
                (waiting, release)
            });
            if let Some(gate) = gate {
                gate.arm();
            }
            let loading = f.load(0);
            let release = if let Some((waiting, release)) = capture_pause {
                waiting.await.unwrap();
                Some(release)
            } else {
                gate.expect("runtime gate").entered().await;
                None
            };
            {
                let registry = f.manager.registry.0.lock().unwrap();
                let Entry::Loading(flight) = &registry.entries[id] else {
                    panic!("runtime has not been published at {cut:?}");
                };
                assert_eq!(
                    flight
                        .initialization
                        .prepared_runtime()
                        .map(|runtime| runtime.is_activated()),
                    match cut {
                        ResumeCut::Prepared => Some(false),
                        ResumeCut::Activated => Some(true),
                        _ => None,
                    },
                    "{cut:?}"
                );
            }
            let endpoint = if cut == ResumeCut::Reservation {
                assert!(
                    f.manager
                        .execution_endpoint(&session.id)
                        .unwrap_err()
                        .to_string()
                        .contains("preparation in progress")
                );
                assert!(!pending_execution(&f, &session.id));
                None
            } else {
                let endpoint = f.manager.execution_endpoint(&session.id).unwrap();
                assert!(endpoint.control().is_some(), "{cut:?}");
                Some(endpoint)
            };
            f.host.begin_drain();
            let host = f.host.clone();
            let draining = tokio::spawn(async move { host.drain().await });
            probe
                .unloads_joined
                .subscribe()
                .wait_for(|n| *n == 1)
                .await
                .unwrap();
            if let Some(release) = release {
                release.send(()).unwrap();
            } else {
                gate.expect("runtime gate").release();
            }
            assert_eq!(
                loading.await.unwrap().unwrap_err(),
                RuntimeManagerError::LoadingCancelled,
                "{cut:?}"
            );
            assert_eq!(draining.await.unwrap(), Vec::<String>::new(), "{cut:?}");
            f.manager.join_local_sessions().await;
            assert_eq!(f.manager.residency(id), ResidencyState::Unloaded, "{cut:?}");
            assert!(
                endpoint.is_none_or(|endpoint| endpoint.control().is_none()),
                "{cut:?}"
            );
            assert!(!pending_execution(&f, &session.id), "{cut:?}");
            f.manager.shutdown_workspace_machine().await.unwrap();
            assert_eq!(f.provider.request_bodies(), Vec::<String>::new(), "{cut:?}");
            assert!(
                !f.manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()
                    .contains_key(&session.id),
                "{cut:?}"
            );
        }
    }))
    .await;
}

async fn fleet_join(f: &Fixture, name: &str) -> crate::local_runtime::fleet::FleetCommand {
    use crate::local_runtime::fleet::{FleetAction, FleetCommand};
    let fleet = f
        .manager
        .fleet_command(FleetCommand {
            command_id: format!("create-{name}"),
            action: FleetAction::Create {
                name: name.into(),
                max_active_members: 1,
            },
        })
        .await
        .unwrap();
    let root = &f.sessions[0];
    FleetCommand {
        command_id: format!("join-{name}"),
        action: FleetAction::Join {
            fleet_id: fleet.fleet_id,
            session_id: root.id.clone(),
            conversation_id: root.active_conversation_id.clone(),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_join_fences_stale_load_deletion_and_native_operations() {
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    bounded(async {
        let f = Fixture::new().await;
        let branch = second_node(&f).await;
        let root = &f.sessions[0];
        let manager = &f.manager;
        let revision = super::deletion::deletion_revision(&f, 0).await;
        let probe = manager.probe(&branch.active_conversation_id);
        probe.before_load_registration.arm();
        let stale = tokio::spawn({
            let manager = manager.clone();
            let branch = branch.clone();
            async move { manager.load(&branch.id, Some(&branch.active_node)).await }
        });
        probe.before_load_registration.entered().await;
        let a = fleet_join(&f, "alpha").await;
        let b = fleet_join(&f, "beta").await;
        let (first, second) = tokio::join!(manager.fleet_command(a), manager.fleet_command(b));
        assert_ne!(first.is_ok(), second.is_ok());
        probe.before_load_registration.release();
        assert!(stale.await.unwrap().is_err());
        assert!(
            manager
                .replace(&root.id, Some(&branch.active_node))
                .await
                .is_err()
        );
        assert!(
            manager
                .retry_failed_initialization(
                    &root.id,
                    Some(&branch.active_node),
                    crate::local_runtime::composition::SubmissionIntent::now()
                )
                .await
                .is_err()
        );
        assert!(
            manager
                .sessions
                .set_current_node(&root.id, &branch.active_node)
                .await
                .is_err()
        );
        assert!(matches!(
            manager.delete_session(&root.id, &revision).await.unwrap(),
            SessionDeleteResult::Blocked { .. }
        ));
        let loaded = manager.load(&root.id, None).await.unwrap();
        assert!(manager.begin_switch(&root.id).await.is_err());
        assert!(
            manager
                .archive_thread(root.active_conversation_id.clone(), true)
                .await
                .is_err()
        );
        assert!(manager.is_current(loaded.conversation_id(), loaded.incarnation_id()));
        manager.unload(loaded.conversation_id()).await.unwrap();
        manager.load(&root.id, None).await.unwrap();
        f.close().await;
    })
    .await;
}

async fn invitation(
    f: &Fixture,
) -> (
    crate::local_runtime::fleet::FleetAuthority,
    String,
    crate::local_runtime::fleet::FleetManagement,
) {
    use crate::local_runtime::fleet::{
        FleetAction, FleetAuthority, FleetCommand, FleetCreation, FleetManagement,
    };
    let caller = &f.sessions[1];
    let team = f
        .manager
        .fleet_manager()
        .create(
            &caller.id,
            &caller.active_conversation_id,
            "organize",
            FleetCreation {
                name: "Team".into(),
                max_active_members: 2,
            },
        )
        .await
        .unwrap();
    let started = f
        .manager
        .fleet_command(FleetCommand {
            command_id: "activate".into(),
            action: FleetAction::Start {
                fleet_id: team.fleet_id.clone(),
                expected_revision: f.manager.fleet_list().await.unwrap()[0].revision.clone(),
            },
        })
        .await
        .unwrap();
    let target = &f.sessions[0];
    (
        FleetAuthority {
            fleet: team.fleet_id,
            run: started.run_id.unwrap(),
            membership: team.membership_id.unwrap(),
        },
        f.manager.fleet_list().await.unwrap()[0].revision.clone(),
        FleetManagement::Invite {
            session_id: target.id.clone(),
            conversation_id: target.active_conversation_id.clone(),
        },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_join_loses_to_storage_residency_and_switch_claims() {
    bounded(async {
        let f = Fixture::new().await;
        let (grant, revision, invite) = invitation(&f).await;
        let agent = f.manager.fleet_manager();
        let branch = second_node(&f).await;
        let manager = &f.manager;
        let probe = manager.probe(&branch.active_conversation_id);
        probe.storage_before_close.arm();
        let storage = tokio::spawn({
            let manager = manager.clone();
            let branch = branch.clone();
            async move {
                manager
                    .schedule_operation(
                        &branch.id,
                        &branch.active_node,
                        crate::scheduler::ScheduleOperation::Recover,
                    )
                    .await
            }
        });
        probe.storage_before_close.entered().await;
        assert!(
            agent
                .manage(&grant, "storage", &revision, invite.clone())
                .await
                .is_err()
        );
        assert!(
            manager
                .fleet_command(fleet_join(&f, "storage").await)
                .await
                .is_err()
        );
        probe.storage_before_close.release();
        storage.await.unwrap().unwrap();
        manager
            .load(&branch.id, Some(&branch.active_node))
            .await
            .unwrap();
        assert!(
            manager
                .fleet_command(fleet_join(&f, "resident").await)
                .await
                .is_err()
        );
        manager
            .unload(&branch.active_conversation_id)
            .await
            .unwrap();
        let switch = manager.begin_switch(&branch.id).await.unwrap();
        assert!(
            agent
                .manage(&grant, "switch", &revision, invite.clone())
                .await
                .is_err()
        );
        assert!(
            manager
                .fleet_command(fleet_join(&f, "switch").await)
                .await
                .is_err()
        );
        drop(switch);
        manager
            .fleet_command(fleet_join(&f, "available").await)
            .await
            .unwrap();
        assert!(
            agent
                .manage(&grant, "competing", &revision, invite)
                .await
                .is_err()
        );
        assert!(
            manager
                .schedule_operation(
                    &branch.id,
                    &branch.active_node,
                    crate::scheduler::ScheduleOperation::Recover
                )
                .await
                .is_err()
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_join_blocks_prepared_branch_publication_but_preserves_fork() {
    bounded(async {
        let f = Fixture::new().await;
        let root = &f.sessions[0];
        let (revision, boundary) = seed_branch(&f).await;
        let sessions = &f.manager.sessions;
        let gate = Arc::new(crate::runtime::conversation_runtime::Gate::default());
        let release = gate.arm_scoped();
        *sessions.copy_publication_gate.lock().unwrap() = Some(gate.clone());
        let branch = tokio::spawn({
            let worker = sessions.clone();
            let root = root.clone();
            let boundary = boundary.clone();
            async move {
                worker
                    .branch_session_node(&root.id, &root.active_node, revision, &boundary)
                    .await
            }
        });
        tokio::task::spawn_blocking(move || gate.wait_entered())
            .await
            .unwrap();
        f.manager
            .fleet_command(fleet_join(&f, "branch").await)
            .await
            .unwrap();
        drop(release);
        assert!(
            branch
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("Fleet")
        );
        let fork = sessions
            .fork_session(&root.id, None, revision, &boundary)
            .await
            .unwrap()
            .session;
        assert_ne!(fork.id, root.id);
        assert_ne!(fork.active_conversation_id, root.active_conversation_id);
        assert_eq!(f.manager.fleet_list().await.unwrap()[0].members.len(), 1);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_join_loses_to_archive_and_deletion_before_commit() {
    bounded(async {
        let f = Fixture::new().await;
        let (grant, proposal, invite) = invitation(&f).await;
        let agent = f.manager.fleet_manager();
        let id = f.id(0).await;
        let manager = &f.manager;
        let probe = manager.probe(&id);
        f.load(0).await.unwrap().unwrap();
        probe.before_shutdown.arm();
        let archive = tokio::spawn({
            let manager = manager.clone();
            let id = id.clone();
            async move { manager.archive_thread(id, true).await }
        });
        probe.before_shutdown.entered().await;
        assert!(
            agent
                .manage(&grant, "archiving", &proposal, invite.clone())
                .await
                .is_err()
        );
        assert!(
            manager
                .fleet_command(fleet_join(&f, "archiving").await)
                .await
                .is_err()
        );
        probe.before_shutdown.release();
        archive.await.unwrap().unwrap();
        assert!(
            manager
                .fleet_command(fleet_join(&f, "archived").await)
                .await
                .is_err()
        );
        manager.archive_thread(id, false).await.unwrap();
        let revision = super::deletion::deletion_revision(&f, 0).await;
        probe.after_delete_fence.arm();
        let deletion = super::deletion::delete_task(&f, 0, revision);
        probe.after_delete_fence.entered().await;
        assert!(
            agent
                .manage(&grant, "deleting", &proposal, invite.clone())
                .await
                .is_err()
        );
        assert!(
            manager
                .fleet_command(fleet_join(&f, "deleting").await)
                .await
                .is_err()
        );
        probe.after_delete_fence.release();
        assert!(matches!(
            deletion.await.unwrap().unwrap(),
            crate::local_runtime::session::deletion::SessionDeleteResult::Deleted { .. }
        ));
        assert!(
            agent
                .manage(&grant, "deleted", &proposal, invite)
                .await
                .is_err()
        );
        assert!(
            manager
                .fleet_command(fleet_join(&f, "deleted").await)
                .await
                .is_err()
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_join_restores_exact_claim_on_reopen() {
    bounded(async {
        let f = Fixture::new().await;
        let branch = second_node(&f).await;
        f.manager
            .fleet_command(fleet_join(&f, "reopen").await)
            .await
            .unwrap();
        let configuration = f.manager.configuration.clone();
        let credentials = f.manager.credentials.clone();
        f.close().await;
        drop(f.host);
        drop(f.manager);
        let controller =
            crate::local_runtime::session_controller::SessionController::open(&f.archive_root)
                .unwrap();
        let manager = SessionRuntimeManager::new(
            controller,
            configuration,
            credentials,
            crate::local_runtime::composition::LocalRuntimeDependencies::default(),
            RuntimeResidencyPolicy {
                max_resident_runtimes: None,
                idle_grace: std::time::Duration::from_secs(300),
            },
        )
        .unwrap();
        manager.seed_workspaces(&f.workspaces).await.unwrap();
        assert!(
            manager
                .load(&branch.id, Some(&branch.active_node))
                .await
                .is_err()
        );
        let runtime = manager.load(&branch.id, None).await.unwrap();
        assert_eq!(
            runtime.conversation_id(),
            &f.sessions[0].active_conversation_id
        );
        manager.unload(runtime.conversation_id()).await.unwrap();
        manager.shutdown_workspace_machine().await.unwrap();
    })
    .await;
}
