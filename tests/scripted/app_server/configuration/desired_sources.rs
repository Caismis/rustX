#![allow(clippy::large_futures)]
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue385_user_commit_refreshes_desired_source_of_sessionless_workspace() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let workspace = std::fs::canonicalize(&fixture.workspaces[0]).unwrap();
        write_guidance(&fixture, "available A".into()).await;
        source_settled(&fixture, &SourceTarget::User).await;
        let first = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        fixture.manager.load(&first.id, None).await.unwrap();
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "available A"
            );
        }
        let SessionDeleteResult::Preview { preview } =
            fixture.manager.sessions.delete_preview(&first.id).await
        else {
            panic!("preview")
        };
        let deleted = fixture
            .manager
            .delete_session(&first.id, &preview.target_revision)
            .await
            .unwrap();
        assert!(matches!(deleted, SessionDeleteResult::Deleted { .. }));
        assert_eq!(
            fixture
                .manager
                .sessions
                .list_sessions(None, 0, 32)
                .await
                .unwrap()
                .sessions,
            [] as [crate::local_runtime::session::SessionSummary; 0]
        );
        assert_eq!(
            fixture.manager.diagnostics().sessions,
            [] as [crate::local_runtime::session_runtime_manager::SessionResidencyDiagnostic; 0]
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "available A"
            );
            assert!(applications.test_desired_source(&workspace).is_none());
        }
        write_guidance(&fixture, "desired B".into()).await;
        source_settled(&fixture, &SourceTarget::User).await;
        assert_eq!(
            fixture
                .manager
                .sessions
                .list_sessions(None, 0, 32)
                .await
                .unwrap()
                .sessions,
            [] as [crate::local_runtime::session::SessionSummary; 0]
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        let desired_revision = {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "available A"
            );
            let desired = applications
                .test_desired_source(&workspace)
                .expect("User commit refreshes a sessionless Workspace")
                .as_ref()
                .expect("desired capture");
            assert_eq!(
                guidance(&desired.context.as_ref().unwrap().project_context_files),
                "desired B"
            );
            desired.revision.clone()
        };
        let second = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            guidance(
                &fixture
                    .manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()[&second.id]
                    .project_context_files
            ),
            "available A"
        );
        assert!(fixture.manager.configuration_runtime(&second.id).is_none());
        assert!(fixture.manager.applications.is_deferred(second.id.as_str()));
        let pending = fixture
            .manager
            .configuration_application(&second.id)
            .unwrap();
        assert!(
            pending
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        assert_eq!(
            pending.desired.input_revision.as_deref(),
            Some(desired_revision.as_str())
        );
        assert!(
            pending
                .units
                .values()
                .all(|unit| matches!(unit, UnitApplication::Preparing))
        );
        fixture.manager.load(&second.id, None).await.unwrap();
        let adopted = session_applied(&fixture, &second.id).await;
        assert_eq!(
            adopted.units[&ApplyUnit::Instructions],
            UnitApplication::Applied
        );
        assert_eq!(
            guidance(
                fixture
                    .manager
                    .configuration_runtime(&second.id)
                    .unwrap()
                    .runtime_resources()
                    .project_context_files()
            ),
            "desired B"
        );
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "desired B"
            );
        }
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue385_failed_preparation_after_user_commit_keeps_last_good_available() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let workspace = std::fs::canonicalize(&fixture.workspaces[0]).unwrap();
        write_guidance(&fixture, "available A".into()).await;
        source_settled(&fixture, &SourceTarget::User).await;
        let first = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        fixture.manager.load(&first.id, None).await.unwrap();
        let SessionDeleteResult::Preview { preview } =
            fixture.manager.sessions.delete_preview(&first.id).await
        else {
            panic!("preview")
        };
        fixture
            .manager
            .delete_session(&first.id, &preview.target_revision)
            .await
            .unwrap();
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        write_guidance(&fixture, "desired B".into()).await;
        source_settled(&fixture, &SourceTarget::User).await;
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        let second = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            guidance(
                &fixture
                    .manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()[&second.id]
                    .project_context_files
            ),
            "available A"
        );
        assert!(fixture.manager.applications.is_deferred(second.id.as_str()));
        let probe = fixture.manager.probe(&second.active_conversation_id);
        probe.fail_configuration_once.store(true, Ordering::SeqCst);
        fixture.manager.load(&second.id, None).await.unwrap();
        let failed = session_settled(&fixture, &second.id).await;
        assert!(matches!(
            failed.units[&ApplyUnit::Instructions],
            UnitApplication::Failed { .. }
        ));
        assert!(
            failed
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "available A"
            );
            let desired = applications
                .test_desired_source(&workspace)
                .unwrap()
                .as_ref()
                .unwrap();
            assert_eq!(
                guidance(&desired.context.as_ref().unwrap().project_context_files),
                "desired B"
            );
        }
        assert_eq!(
            guidance(
                fixture
                    .manager
                    .configuration_runtime(&second.id)
                    .unwrap()
                    .runtime_resources()
                    .project_context_files()
            ),
            "available A"
        );
        let third = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            guidance(
                &fixture
                    .manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()[&third.id]
                    .project_context_files
            ),
            "available A"
        );
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                guidance(
                    &applications
                        .test_available(&workspace)
                        .unwrap()
                        .project_context_files
                ),
                "available A"
            );
        }
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue385_future_default_source_generation_publishes_without_session_mutation() {
    use crate::local_runtime::configuration::settings::{SessionModelsView, SourceTarget};
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let workspace = std::fs::canonicalize(&fixture.workspaces[0]).unwrap();
        let model_a = rustx_declarations::model::catalog::ModelRef::parse("local/a").unwrap();
        let model_b = rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap();
        let selected = |model: &rustx_declarations::model::catalog::ModelRef| {
            Some(crate::model::session::SessionModelConfig::of(model.clone()))
        };
        let first = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        fixture.manager.load(&first.id, None).await.unwrap();
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                applications
                    .test_available(&workspace)
                    .unwrap()
                    .config
                    .initial_model()
                    .model,
                model_a
            );
        }
        let SessionDeleteResult::Preview { preview } =
            fixture.manager.sessions.delete_preview(&first.id).await
        else {
            panic!("preview")
        };
        let deleted = fixture
            .manager
            .delete_session(&first.id, &preview.target_revision)
            .await
            .unwrap();
        assert!(matches!(deleted, SessionDeleteResult::Deleted { .. }));
        assert_eq!(
            fixture
                .manager
                .sessions
                .list_sessions(None, 0, 32)
                .await
                .unwrap()
                .sessions,
            [] as [crate::local_runtime::session::SessionSummary; 0]
        );
        assert_eq!(
            fixture.manager.diagnostics().sessions,
            [] as [crate::local_runtime::session_runtime_manager::SessionResidencyDiagnostic; 0]
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        let mut added = issue459_authored_a(&fixture).await;
        added.id = "c".into();
        write(
            &fixture,
            0,
            ConfigMutation::Model {
                id: "local/c".into(),
                authored: Some(added),
            },
        )
        .await;
        let source = fixture
            .manager
            .source_settings(&SourceTarget::Workspace {
                directory: workspace.clone(),
            })
            .await
            .unwrap();
        let Some(SessionModelsView::Available {
            catalog,
            default_model,
        }) = source.session_models
        else {
            panic!("published creation catalog")
        };
        assert_eq!(default_model.model, model_a);
        assert!(
            catalog
                .models
                .iter()
                .any(|entry| entry.model.as_str() == "local/c")
        );

        write(
            &fixture,
            0,
            ConfigMutation::RootModel {
                authored: Some(crate::local_runtime::authoring::ModelLayer {
                    model: Some(model_b.clone()),
                    ..Default::default()
                }),
            },
        )
        .await;
        source_settled(&fixture, &SourceTarget::User).await;
        assert_eq!(
            fixture
                .manager
                .sessions
                .list_sessions(None, 0, 32)
                .await
                .unwrap()
                .sessions,
            [] as [crate::local_runtime::session::SessionSummary; 0]
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        let desired_revisions = {
            let applications = fixture.manager.applications.lock();
            let available = applications.test_available(&workspace).unwrap();
            assert_eq!(available.config.initial_model().model, model_b);
            let desired = applications
                .test_desired_source(&workspace)
                .expect("User commit refreshes a sessionless Workspace")
                .as_ref()
                .expect("desired capture");
            let context = desired.context.as_ref().expect("desired context");
            assert_eq!(context.config.initial_model().model, model_b);
            assert_ne!(available.source_revisions, context.source_revisions);
            context.source_revisions.clone()
        };
        let second = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&second.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_b)
        );
        assert!(fixture.manager.configuration_runtime(&second.id).is_none());
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        let pending = fixture
            .manager
            .configuration_application(&second.id)
            .expect("the unpublished source generation rides this Session scope");
        assert!(
            pending
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        assert!(
            pending
                .units
                .values()
                .all(|unit| matches!(unit, UnitApplication::Preparing)),
            "{pending:?}"
        );
        assert!(fixture.manager.applications.is_deferred(second.id.as_str()));
        fixture.manager.load(&second.id, None).await.unwrap();
        let settled = session_settled(&fixture, &second.id).await;
        assert!(
            settled
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready),
            "{settled:?}"
        );
        assert!(
            settled
                .units
                .values()
                .all(|unit| *unit == UnitApplication::Applied),
            "{settled:?}"
        );
        assert_eq!(
            fixture
                .manager
                .probe(&second.active_conversation_id)
                .configuration_preparations
                .load(Ordering::SeqCst),
            0
        );
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&second.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_b),
            "publication never mutates the resident Session's selection"
        );
        {
            let applications = fixture.manager.applications.lock();
            let available = applications.test_available(&workspace).unwrap();
            assert_eq!(
                available.source_revisions, desired_revisions,
                "the joining Session publishes generation B"
            );
            assert_eq!(available.config.initial_model().model, model_b);
        }
        let third = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&third.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_b)
        );
        assert!(!fixture.manager.applications.is_deferred(third.id.as_str()));
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&second.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_b)
        );
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue385_failed_future_default_publication_keeps_last_good_available() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::session::deletion::SessionDeleteResult;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let workspace = std::fs::canonicalize(&fixture.workspaces[0]).unwrap();
        let model_a = rustx_declarations::model::catalog::ModelRef::parse("local/a").unwrap();
        let model_b = rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap();
        let selected = |model: &rustx_declarations::model::catalog::ModelRef| {
            Some(crate::model::session::SessionModelConfig::of(model.clone()))
        };
        let first = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        fixture.manager.load(&first.id, None).await.unwrap();
        let SessionDeleteResult::Preview { preview } =
            fixture.manager.sessions.delete_preview(&first.id).await
        else {
            panic!("preview")
        };
        fixture
            .manager
            .delete_session(&first.id, &preview.target_revision)
            .await
            .unwrap();
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .entries
                .is_empty()
        );
        issue459_edit(&fixture, |document| {
            document["agent"]["model"]["model"] = "local/b".into();
        })
        .await;
        source_settled(&fixture, &SourceTarget::User).await;
        let second = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&second.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_a)
        );
        let pending = fixture
            .manager
            .configuration_application(&second.id)
            .expect("the unpublished source generation rides this Session scope");
        assert!(
            pending
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        assert!(fixture.manager.applications.is_deferred(second.id.as_str()));
        std::fs::write(fixture.workspaces[0].join("rustx.toml"), "broken = [").unwrap();
        fixture
            .manager
            .reconcile_configuration(&SourceTarget::Workspace {
                directory: fixture.workspaces[0].clone(),
            })
            .await
            .unwrap();
        let failed = session_settled(&fixture, &second.id).await;
        assert!(
            failed
                .units
                .values()
                .any(|unit| matches!(unit, UnitApplication::Failed { .. })),
            "{failed:?}"
        );
        assert!(
            failed
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        {
            let applications = fixture.manager.applications.lock();
            assert_eq!(
                applications
                    .test_available(&workspace)
                    .unwrap()
                    .config
                    .initial_model()
                    .model,
                model_a
            );
            assert!(
                applications
                    .test_desired_source(&workspace)
                    .unwrap()
                    .is_err(),
                "the broken generation is retained as the failed desired source"
            );
        }
        let third = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&third.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_a)
        );
        std::fs::write(
            fixture.workspaces[0].join("rustx.toml"),
            "[environment]\nRESIDENCY_SESSION = \"A\"\n",
        )
        .unwrap();
        fixture
            .manager
            .reconcile_configuration(&SourceTarget::Workspace {
                directory: fixture.workspaces[0].clone(),
            })
            .await
            .unwrap();
        let mut changes = fixture.manager.configuration_changes();
        loop {
            {
                let applications = fixture.manager.applications.lock();
                if applications
                    .test_available(&workspace)
                    .is_some_and(|available| available.config.initial_model().model == model_b)
                {
                    break;
                }
            }
            changes.changed().await.unwrap();
        }
        let fourth = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: fixture.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap()
            .session;
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&fourth.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_b)
        );
        assert_eq!(
            fixture
                .manager
                .sessions
                .read_settings(&second.id)
                .await
                .unwrap()
                .1
                .model,
            selected(&model_a)
        );
        fixture.close().await;
    }))
    .await;
}
