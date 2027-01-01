#![allow(clippy::large_futures)]
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn web08_source_and_session_cas_cross_the_real_protocol_boundary() {
    use crate::local_runtime::configuration::settings::SourceMutation;
    use {crate::model::session::SessionModelConfig, rustx_declarations::model::catalog::ModelRef};
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        std::fs::write(
            f.workspaces[0].join("rustx.toml"),
            "[agent]\nworkflows = ['check']\n",
        )
        .unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let _id = f.sessions[0].id.clone();
        let MethodResult::SourceSettings {
            projection,
            ..
        } = call(
            &connection,
            1,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
            },
        )
        .await
        else {
            panic!()
        };
        let projection=projection.inline.expect("bounded fixture source");
        assert!(projection.user.authored.is_some());
        assert!(projection.workspace.is_none());
        assert!(projection.user.authored.as_ref().unwrap().models.as_ref().unwrap().contains_key("local/b"));
        let expected = projection.user.revision.clone();
        let selection = Some(SessionModelConfig::of(ModelRef::parse("local/b").unwrap()));
        let MethodResult::SourcesWritten { revision: written_revision, .. } = call(
            &connection,
            2,
            Method::SourcesWrite {
                execution_session: None,
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
                expected_revision: expected.clone(),
                mutation: SourceMutation::Config { mutation: crate::local_runtime::configuration::settings::ConfigMutation::RootModel {
                    authored: Some(
                        crate::local_runtime::authoring::ModelLayer {
                            model: Some(ModelRef::parse("local/b").unwrap()),
                            ..Default::default()
                        },
                    ),
                } },
            },
        )
        .await
        else {
            panic!()
        };
        let MethodResult::SourceSettings { projection: saved, .. } = call(
            &connection, 1002, Method::SourcesRead { target: crate::local_runtime::configuration::settings::SourceTarget::User },
        ).await else { panic!("explicit source reread after confirmed write") };
        let saved=saved.inline.expect("bounded fixture source");
        assert_eq!(saved.user.revision, written_revision);
        assert_ne!(saved.user.revision, expected);
        assert_eq!(
            saved.user.authored.as_ref().unwrap().agent.as_ref().unwrap().model.as_ref().unwrap().model,
            selection.as_ref().map(|s| s.model.clone())
        );
        assert!(matches!(
            rejected(
                &connection,
                Method::SourcesWrite {
                    execution_session: None,
                    target: crate::local_runtime::configuration::settings::SourceTarget::User,
                    expected_revision: expected,
                    mutation: SourceMutation::Config { mutation: crate::local_runtime::configuration::settings::ConfigMutation::RootModel { authored: None } }
                }
            )
            .await,
            ErrorData::SourceConflict {
                ..
            }
        ));
        let MethodResult::SourceSettings {
            projection: fresh, ..
        } = call(
            &connection,
            3,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
            },
        )
        .await
        else {
            panic!()
        };
        let fresh=fresh.inline.expect("bounded fixture source");
        assert_eq!(fresh.user, saved.user);
        let error = f
            .manager
            .configuration
            .resolve_session(
                &crate::local_runtime::configuration::SessionConfigInput::new(
                    f.workspaces[0].clone(),
                ),
            )
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("unknown field `workflows`"), "{error}");
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn web08_catalog_commit_preserves_admitted_attempt_and_updates_cold_resolution() {
    use crate::local_runtime::configuration::settings::SourceMutation;
    bounded(Box::pin(async {
        let f = Fixture::with_session_count(None, 1).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let initial = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        let mut model = initial
            .user
            .authored
            .as_ref()
            .unwrap()
            .models
            .as_ref()
            .unwrap()["local/a"]
            .clone();
        model.request_params = None;
        model.default_profile = Some(rustx_declarations::model::catalog::ModelProfileId::new(
            "old",
        ));
        model.profiles = Some(
            ["old", "new"]
                .into_iter()
                .map(|name| {
                    (
                        rustx_declarations::model::catalog::ModelProfileId::new(name),
                        crate::model::authoring::Profile {
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        f.manager
            .write_source_settings(
                &crate::local_runtime::configuration::settings::SourceTarget::User,
                initial.user.revision,
                SourceMutation::Config {
                    mutation:
                        crate::local_runtime::configuration::settings::ConfigMutation::Model {
                            id: "local/a".into(),
                            authored: Some(model),
                        },
                },
            )
            .await
            .unwrap();
        let target = attach(&connection, &f, 0).await;
        call(
            &connection,
            101,
            Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: vec![UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: "request-A".into(),
                    },
                )],
            },
        )
        .await;
        f.gates[0].wait_entered().await;
        let runtime = f.manager.load(&target.session_id, None).await.unwrap();
        let before = runtime.client().checkpoint().unwrap().snapshot;
        let MethodResult::SourceSettings { projection, .. } = call(
            &connection,
            102,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
            },
        )
        .await
        else {
            panic!()
        };
        let projection = projection.inline.expect("bounded fixture source");
        let mut model = projection
            .user
            .authored
            .as_ref()
            .unwrap()
            .models
            .as_ref()
            .unwrap()["local/a"]
            .clone();
        model.max_output_tokens = 2048;
        model.default_profile = Some(rustx_declarations::model::catalog::ModelProfileId::new(
            "new",
        ));
        model.profiles.as_mut().unwrap().insert(
            rustx_declarations::model::catalog::ModelProfileId::new("new"),
            crate::model::authoring::Profile {
                max_output_tokens: Some(1024),
                request_params: crate::toml_authoring::AuthoredRequestParams(
                    serde_json::from_value(serde_json::json!({"temperature": 0.8, "stop": [null]}))
                        .unwrap(),
                ),
            },
        );
        let MethodResult::SourcesWritten { .. } = call(
            &connection,
            103,
            Method::SourcesWrite {
                execution_session: None,
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
                expected_revision: projection.user.revision,
                mutation: SourceMutation::Config {
                    mutation:
                        crate::local_runtime::configuration::settings::ConfigMutation::Model {
                            id: "local/a".into(),
                            authored: Some(model),
                        },
                },
            },
        )
        .await
        else {
            panic!("confirmed native source-write receipt")
        };
        let after = runtime.client().checkpoint().unwrap().snapshot;
        assert_eq!(before.resources, after.resources);
        assert_eq!(before.capabilities, after.capabilities);
        assert_eq!(
            before.attempt.as_ref().unwrap().execution_settings,
            after.attempt.as_ref().unwrap().execution_settings
        );
        assert_eq!(before.model, after.model);
        assert_eq!(
            before.attempt.as_ref().unwrap().model,
            after.attempt.as_ref().unwrap().model
        );
        let prospective = f
            .manager
            .configuration
            .resolve_session(
                &crate::local_runtime::configuration::SessionConfigInput::new(
                    f.workspaces[0].clone(),
                ),
            )
            .unwrap();
        let next = prospective
            .models
            .model(&rustx_declarations::model::catalog::ModelRef::parse("local/a").unwrap())
            .unwrap();
        let frozen = after.attempt.as_ref().unwrap().model.as_ref().unwrap();
        assert_eq!(next.id.as_str(), "a");
        assert_eq!(next.max_output_tokens, 2048);
        assert_eq!(frozen.primary.max_output_tokens, 4096);
        assert_eq!(next.default_profile.as_ref().unwrap().as_str(), "new");
        assert_eq!(frozen.primary.profile.as_ref().unwrap().as_str(), "old");
        let new = &next.profiles[&rustx_declarations::model::catalog::ModelProfileId::new("new")];
        assert_eq!(new.request_params["temperature"], 0.8);
        assert_eq!(new.request_params["stop"][0], serde_json::Value::Null);
        assert_eq!(new.max_output_tokens, Some(1024));
        assert!(frozen.primary.request_params.is_empty());
        super::super::configuration::settled(&f, 0).await;
        let created = f
            .manager
            .create_session(crate::local_runtime::session::SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: f.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap();
        let cold = attach_session(&connection, &created.session).await;
        let catalog = read_catalog_result(
            call(&connection, 104, Method::ModelCatalog { target: cold }).await,
        );
        assert_eq!(
            catalog
                .models
                .iter()
                .find(|m| m.model.to_string() == "local/a")
                .unwrap()
                .max_output_tokens,
            2048
        );
        f.gates[0].release();
        f.close().await;
    }))
    .await;
}

fn source_gate(
    f: &Fixture,
    point: &'static str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    f.manager.configuration.test_hooks.insert(point, move || {
        entered.send(()).unwrap();
        resume.recv().unwrap();
    });
    (waiting, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c12_source_read_is_independent_of_concurrent_session_revision() {
    bounded(async {
        let f = Fixture::new().await;
        let id = f.sessions[0].id.clone();
        let before = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        let revision = f
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .settings_revision(&id)
            .unwrap();
        let document_lock =
            crate::local_runtime::settings::lock_document(std::path::Path::new(&before.user.path))
                .unwrap();
        let (entered, resume) = source_gate(&f, "before_documents");
        let manager = f.manager.clone();
        let _read_id = id.clone();
        let read = tokio::spawn(async move {
            manager
                .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
                .await
        });
        entered.await.unwrap();
        resume.send(()).unwrap();
        let mut catalog = f.manager.sessions.catalog.lock().await;
        catalog.settings_revision(&f.sessions[1].id).unwrap();
        let (_, mut settings) = catalog.lineage(&id, None).unwrap();
        settings.model = Some(crate::model::session::SessionModelConfig::of(
            rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap(),
        ));
        let next = catalog.replace_settings(&id, revision, settings).unwrap();
        drop(catalog);
        assert!(
            !read.is_finished(),
            "held document lock prevents source completion"
        );
        drop(document_lock);
        assert!(read.await.unwrap().is_ok());
        let after = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        let (current, settings) = f.manager.sessions.read_settings(&id).await.unwrap();
        let selected = settings.model;
        assert_eq!(current, next);
        assert_eq!(selected.unwrap().model.to_string(), "local/b");
        assert_eq!(after.user.revision, before.user.revision);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c12_source_commit_is_independent_of_concurrent_session_revision() {
    use crate::local_runtime::configuration::settings::SourceMutation;
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.sessions[0].id.clone();
        let before = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        let revision = f
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .settings_revision(&id)
            .unwrap();
        let (entered, resume) = source_gate(&f, "before_publication");
        let mut model = before
            .user
            .authored
            .as_ref()
            .unwrap()
            .models
            .as_ref()
            .unwrap()["local/a"]
            .clone();
        model.max_output_tokens = 2048;
        let manager = f.manager.clone();
        let _write_id = id.clone();
        let write = tokio::spawn(async move {
            manager
                .write_source_settings(
                    &crate::local_runtime::configuration::settings::SourceTarget::User,
                    before.user.revision,
                    SourceMutation::Config {
                        mutation:
                            crate::local_runtime::configuration::settings::ConfigMutation::Model {
                                id: "local/a".into(),
                                authored: Some(model),
                            },
                    },
                )
                .await
        });
        entered.await.unwrap();
        let mut catalog = f.manager.sessions.catalog.lock().await;
        let (_, settings) = catalog.lineage(&id, None).unwrap();
        catalog.replace_settings(&id, revision, settings).unwrap();
        drop(catalog);
        resume.send(()).unwrap();
        assert!(write.await.unwrap().is_ok());
        let fresh = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        assert_eq!(
            fresh
                .user
                .authored
                .as_ref()
                .unwrap()
                .models
                .as_ref()
                .unwrap()["local/a"]
                .max_output_tokens,
            2048
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c12_mcp_source_commit_is_independent_of_session_revision() {
    use crate::local_runtime::configuration::settings::{McpWrite, SourceMutation};
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.sessions[0].id.clone();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let before = f
            .manager
            .source_settings(&crate::local_runtime::configuration::settings::SourceTarget::User)
            .await
            .unwrap();
        let revision = f
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .settings_revision(&id)
            .unwrap();
        let mutation = SourceMutation::Mcp {
            id: crate::runtime::identity::McpServerId::new("fixture"),
            authored: Some(McpWrite {
                bearer_token: None,
                definition: serde_json::from_value(
                    serde_json::json!({"command":"never-start-unselected-fixture"}),
                )
                .unwrap(),
                retained_env: vec![],
                retained_headers: vec![],
            }),
        };
        let (entered, resume) = source_gate(&f, "before_publication");
        let manager = f.manager.clone();
        let _write_id = id.clone();
        let expected = before.user_mcp.revision.clone();
        let write = tokio::spawn(async move {
            manager
                .write_source_settings(
                    &crate::local_runtime::configuration::settings::SourceTarget::User,
                    expected,
                    mutation,
                )
                .await
        });
        entered.await.unwrap();
        let mut catalog = f.manager.sessions.catalog.lock().await;
        let (_, settings) = catalog.lineage(&id, None).unwrap();
        catalog.replace_settings(&id, revision, settings).unwrap();
        drop(catalog);
        resume.send(()).unwrap();
        assert!(write.await.unwrap().is_ok());
        let MethodResult::SourceSettings {
            projection: fresh, ..
        } = call(
            &connection,
            1,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
            },
        )
        .await
        else {
            panic!()
        };
        let fresh = fresh.inline.expect("bounded fixture source");
        assert!(
            fresh
                .user_mcp
                .authored
                .as_ref()
                .unwrap()
                .contains_key(&crate::runtime::identity::McpServerId::new("fixture"))
        );
        assert!(matches!(
            rejected(
                &connection,
                Method::SourcesWrite {
                    execution_session: None,
                    target: crate::local_runtime::configuration::settings::SourceTarget::User,
                    expected_revision: before.user_mcp.revision,
                    mutation: SourceMutation::Mcp {
                        id: crate::runtime::identity::McpServerId::new("fixture"),
                        authored: None
                    }
                }
            )
            .await,
            ErrorData::SourceConflict { .. }
        ));
        let MethodResult::SourcesWritten {
            revision: written_revision,
            ..
        } = call(
            &connection,
            2,
            Method::SourcesWrite {
                execution_session: None,
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
                expected_revision: fresh.user_mcp.revision,
                mutation: SourceMutation::Mcp {
                    id: crate::runtime::identity::McpServerId::new("fixture"),
                    authored: None,
                },
            },
        )
        .await
        else {
            panic!()
        };
        let MethodResult::SourceSettings {
            projection: deleted,
            ..
        } = call(
            &connection,
            1002,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::User,
            },
        )
        .await
        else {
            panic!("explicit source reread after confirmed write")
        };
        let deleted = deleted.inline.expect("bounded fixture source");
        assert_eq!(deleted.user_mcp.revision, written_revision);
        assert!(deleted.user_mcp.authored.as_ref().unwrap().is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cfg332_workspace_mcp_definition_and_config_have_independent_authoring_owners() {
    use crate::local_runtime::configuration::settings::{ConfigMutation, McpWrite, SourceMutation};
    use crate::runtime::identity::McpServerId;
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let _id = f.sessions[0].id.clone();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let before = f
            .manager
            .source_settings(
                &crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                },
            )
            .await
            .unwrap();
        let MethodResult::SourcesWritten {
            revision: written_revision,
            ..
        } = call(
            &connection,
            1,
            Method::SourcesWrite {
                execution_session: None,
                target: crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                },
                expected_revision: before.workspace_mcp.as_ref().unwrap().revision.clone(),
                mutation: SourceMutation::Mcp {
                    id: McpServerId::new("service"),
                    authored: Some(McpWrite {
                        bearer_token: None,
                        definition: serde_json::from_value(
                            serde_json::json!({"command":"never-start-unselected-fixture"}),
                        )
                        .unwrap(),
                        retained_env: vec![],
                        retained_headers: vec![],
                    }),
                },
            },
        )
        .await
        else {
            panic!("source projection")
        };
        let MethodResult::SourceSettings {
            projection: definition,
            ..
        } = call(
            &connection,
            1001,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                },
            },
        )
        .await
        else {
            panic!("explicit source reread after confirmed write")
        };
        let definition = definition.inline.expect("bounded fixture source");
        assert_eq!(
            definition.workspace_mcp.as_ref().unwrap().revision,
            written_revision
        );
        assert_eq!(
            definition.workspace.as_ref().unwrap().revision,
            before.workspace.as_ref().unwrap().revision
        );
        let MethodResult::SourcesWritten {
            revision: written_revision,
            ..
        } = call(
            &connection,
            2,
            Method::SourcesWrite {
                execution_session: None,
                target: crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                },
                expected_revision: definition.workspace.as_ref().unwrap().revision.clone(),
                mutation: SourceMutation::Config {
                    mutation: ConfigMutation::Approval {
                        authored: Some(rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Plan),
                    },
                },
            },
        )
        .await
        else {
            panic!("approval projection")
        };
        let MethodResult::SourceSettings {
            projection: policy, ..
        } = call(
            &connection,
            1002,
            Method::SourcesRead {
                target: crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                },
            },
        )
        .await
        else {
            panic!("explicit source reread after confirmed write")
        };
        let policy = policy.inline.expect("bounded fixture source");
        assert_eq!(
            policy.workspace.as_ref().unwrap().revision,
            written_revision
        );
        assert_eq!(
            policy.workspace_mcp.as_ref().unwrap().revision,
            definition.workspace_mcp.as_ref().unwrap().revision
        );
        assert_ne!(
            policy.workspace.as_ref().unwrap().revision,
            before.workspace.as_ref().unwrap().revision
        );
        assert_eq!(policy.user.revision, before.user.revision);
        let target = attach(&connection, &f, 0).await;
        let MethodResult::EffectiveConfiguration { projection } =
            call(&connection, 3, Method::ConfigurationGet { target }).await
        else {
            panic!("native effective projection")
        };
        let projection = projection.inline.expect("bounded fixture configuration");
        assert_eq!(projection.root_agent.tools.sources.len(), 1);
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        connection.close();
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t15_source_fields_and_many_small_revisions_page_with_exact_cut_evidence() {
    bounded(async {
        use crate::local_runtime::configuration::{observation as source, settings::SourceTarget};
        use base64::Engine;
        let f = Fixture::with_session_count(None, 0).await;
        let mut native = f
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap();
        let title = crate::local_runtime::authoring::AuxiliaryModelAuthoring::Explicit {
            model: rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap(),
            profile: crate::local_runtime::authoring::AuxiliaryProfileAuthoring::ModelDefault {},
            request_params: crate::toml_authoring::AuthoredRequestParams::default(),
            max_output_tokens: Some(crate::local_runtime::authoring::ModelOutput::Limit {
                tokens: 128,
            }),
        };
        native
            .user
            .authored
            .as_mut()
            .unwrap()
            .agent
            .as_mut()
            .unwrap()
            .model
            .as_mut()
            .unwrap()
            .auxiliary = Some(title.clone());
        let inline = source::bounded(&native).unwrap().inline.unwrap();
        assert_eq!(
            inline
                .user
                .authored
                .as_ref()
                .unwrap()
                .agent
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .auxiliary,
            Some(title.clone())
        );
        let mut authored = native
            .user
            .authored
            .as_ref()
            .unwrap()
            .agent
            .as_ref()
            .unwrap()
            .model
            .clone()
            .unwrap();
        let crate::local_runtime::authoring::AuxiliaryModelAuthoring::Explicit {
            request_params,
            ..
        } = authored.auxiliary.as_mut().unwrap()
        else {
            unreachable!()
        };
        request_params.0.insert(
            "exact_title_payload".into(),
            serde_json::Value::String("é\n".repeat(20_000)),
        );
        native
            .user
            .authored
            .as_mut()
            .unwrap()
            .agent
            .as_mut()
            .unwrap()
            .model = Some(authored.clone());
        let title_agent_index = u64::try_from(native.agents.len()).unwrap();
        native.agents.push(
            crate::local_runtime::configuration::settings::AgentSourceView {
                scope: crate::runtime::resources::SourceScope::User,
                name: rustx_events::runtime::subagent::SubagentName::parse("title-reader").unwrap(),
                source: crate::local_runtime::configuration::settings::SourceView {
                    path: "/fixture/title-reader.md".into(),
                    revision: "title-source-v1".into(),
                    diagnostic: None,
                    authored: Some(crate::local_runtime::config::NamedAgentProfileDocument {
                        description: "Inspect".into(),
                        instructions: "é\n".repeat(20_000),
                        ..Default::default()
                    }),
                },
            },
        );
        native.prospective_diagnostic = Some("é\n".repeat(140_000));
        for index in 0..3000 {
            native.resource_revisions.insert(
                std::path::PathBuf::from(format!("resource-{index:05}")),
                "revision".repeat(8),
            );
        }
        native.resource_revisions.insert(
            std::path::PathBuf::from("resource-zzzz"),
            "x".repeat(40_000),
        );
        let projection = source::bounded(&native).unwrap();
        assert!(projection.inline.is_none());
        let mut reconstructed = serde_json::Map::new();
        for field in &projection.fields {
            let value = if let Some(value) = &field.value {
                value.clone()
            } else {
                let reference = field.reference.as_ref().unwrap();
                let mut bytes = Vec::new();
                let mut offset = 0;
                loop {
                    let chunk =
                        source::read(&native, reference, offset, source::READ_BYTES).unwrap();
                    bytes.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(&chunk.data_base64)
                            .unwrap(),
                    );
                    let Some(next) = chunk.next_offset else {
                        break;
                    };
                    assert!(next > offset);
                    offset = next;
                }
                serde_json::from_slice(&bytes).unwrap()
            };
            let serde_json::Value::String(name) = serde_json::to_value(field.name).unwrap() else {
                panic!("field name");
            };
            assert!(reconstructed.insert(name, value).is_none());
        }
        let reconstructed: crate::local_runtime::configuration::settings::SourceSettings =
            rustx_observation::structural_json::decode(serde_json::Value::Object(reconstructed))
                .unwrap();
        assert_eq!(reconstructed, native);
        let response = Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(315),
            result: MethodResult::SourceSettings {
                projection: Box::new(projection.clone()),
            },
        }));
        assert!(serde_json::to_vec(&response).unwrap().len() < 786_432);
        let reference = projection
            .fields
            .iter()
            .find(|field| field.name == source::SourceFieldName::ProspectiveDiagnostic)
            .unwrap()
            .reference
            .as_ref()
            .unwrap();
        let mut offset = 0;
        let mut bytes = vec![];
        loop {
            let chunk = source::read(&native, reference, offset, source::READ_BYTES).unwrap();
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .unwrap();
            assert!(decoded.len() <= 65_536);
            assert!(chunk.end_offset > offset);
            bytes.extend(decoded);
            let Some(next) = chunk.next_offset else {
                break;
            };
            offset = next;
        }
        assert_eq!(
            serde_json::from_slice::<String>(&bytes).unwrap(),
            native.prospective_diagnostic.as_deref().unwrap()
        );
        assert!(source::read(&native, reference, reference.byte_length + 1, 1).is_err());
        let mut offset = 0;
        let mut seen = 0;
        loop {
            let page = source::page(
                &native,
                &projection.revision,
                source::SourceFieldName::ResourceRevisions,
                offset,
                32,
            )
            .unwrap();
            assert!(page.items.len() <= 32);
            assert!(serde_json::to_vec(&page).unwrap().len() < 786_432);
            for item in &page.items {
                assert_eq!(item.index, seen);
                seen += 1;
                if let Some(reference) = &item.reference {
                    let chunk = source::read(&native, reference, 0, 65_536).unwrap();
                    let entry: serde_json::Value = serde_json::from_slice(
                        &base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_base64)
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(entry[0], "resource-zzzz");
                    assert_eq!(entry[1], "x".repeat(40_000));
                }
            }
            let Some(next) = page.next_offset else {
                break;
            };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(
            seen,
            u64::try_from(native.resource_revisions.len()).unwrap()
        );
        let page = source::page(
            &native,
            &projection.revision,
            source::SourceFieldName::Agents,
            title_agent_index,
            1,
        )
        .unwrap();
        let title_reference = page.items[0].reference.as_ref().unwrap();
        let mut title_bytes = Vec::new();
        let mut title_offset = 0;
        loop {
            let chunk =
                source::read(&native, title_reference, title_offset, source::READ_BYTES).unwrap();
            title_bytes.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(chunk.data_base64)
                    .unwrap(),
            );
            let Some(next) = chunk.next_offset else {
                break;
            };
            assert!(next > title_offset);
            title_offset = next;
        }
        let title_entry: serde_json::Value = serde_json::from_slice(&title_bytes).unwrap();
        assert_eq!(
            title_entry["source"]["authored"]["instructions"],
            "é\n".repeat(20_000)
        );
        native
            .user
            .authored
            .as_mut()
            .unwrap()
            .agent
            .as_mut()
            .unwrap()
            .model
            .as_mut()
            .unwrap()
            .auxiliary = Some(title);
        assert_eq!(
            source::read(&native, title_reference, 0, 1).unwrap_err(),
            "source read cut expired"
        );
        native.prospective_diagnostic.as_mut().unwrap().push('x');
        assert_eq!(
            source::read(&native, reference, 0, 1).unwrap_err(),
            "source read cut expired"
        );
        native.prospective_diagnostic = None;
        native.resource_revisions.clear();
        for index in 0..33 {
            native
                .resource_revisions
                .insert(std::path::PathBuf::from(format!("r{index}")), "v".into());
        }
        assert!(
            serde_json::to_vec(&native.resource_revisions)
                .unwrap()
                .len()
                < 16_384
        );
        let small_many = source::bounded(&native).unwrap();
        assert!(
            small_many.inline.is_none(),
            "count budget applies below whole-view byte budget"
        );
        let field = small_many
            .fields
            .iter()
            .find(|field| field.name == source::SourceFieldName::ResourceRevisions)
            .unwrap();
        assert!(
            field.value.is_none(),
            "count budget applies below per-field byte budget"
        );
        assert!(field.reference.as_ref().unwrap().byte_length < 16_384);
        let page = source::page(
            &native,
            &small_many.revision,
            source::SourceFieldName::ResourceRevisions,
            0,
            32,
        )
        .unwrap();
        assert_eq!(page.items.len(), 32);
        assert_eq!(page.next_offset, Some(32));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t15_cold_settings_deferred_value_advances_with_exact_catalog_revision() {
    use crate::local_runtime::configuration::observation as source;
    use base64::Engine;
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let (revision, mut settings) = f
            .manager
            .sessions
            .read_settings(&f.sessions[0].id)
            .await
            .unwrap();
        settings.model = Some(crate::model::session::SessionModelConfig::of(
            rustx_declarations::model::catalog::ModelRef::parse("local/a").unwrap(),
        ));
        settings.model.as_mut().unwrap().auxiliary =
            crate::model::session::AuxiliaryModelPolicy::Explicit {
                model: rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap(),
                profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
                request_params: serde_json::from_value(
                    serde_json::json!({"title_payload": "exact"}),
                )
                .unwrap(),
                max_output_tokens: Some(128),
            };
        assert_eq!(
            source::session_settings(revision, &settings)
                .unwrap()
                .inline
                .unwrap()
                .model,
            settings.model
        );
        settings.model.as_mut().unwrap().request_params.insert(
            "large".into(),
            serde_json::Value::String("é\n".repeat(700_000)),
        );
        let projection = source::session_settings(revision, &settings).unwrap();
        assert!(projection.inline.is_none());
        let reference = projection.reference.as_ref().unwrap();
        assert!(serde_json::to_vec(&projection).unwrap().len() < 786_432);
        let mut bytes = Vec::new();
        let mut offset = 0;
        loop {
            let chunk =
                source::session_settings_read(revision, &settings, reference, offset, 65_536)
                    .unwrap();
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap();
            assert!(decoded.len() <= 65_536);
            assert!(chunk.end_offset > offset);
            bytes.extend(decoded);
            let Some(next) = chunk.next_offset else {
                break;
            };
            offset = next;
        }
        assert_eq!(
            rustx_observation::structural_json::decode::<
                crate::local_runtime::session::SessionPersistentState,
            >(serde_json::from_slice(&bytes).unwrap())
            .unwrap(),
            settings
        );
        assert_eq!(
            source::session_settings_read(revision + 1, &settings, reference, 0, 1).unwrap_err(),
            "source read cut expired"
        );
        let mut modified = reference.clone();
        modified.byte_length += 1;
        assert!(source::session_settings_read(revision, &settings, &modified, 0, 1).is_err());
        assert!(
            source::session_settings_read(
                revision,
                &settings,
                reference,
                reference.byte_length + 1,
                1
            )
            .is_err()
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t15_effective_configuration_preserves_all_fields_and_advancing_pages() {
    use crate::local_runtime::configuration::effective_observation as source;
    use base64::Engine;
    bounded(async {
        let mut phases = FixturePhase::new("effective-configuration-pages");
        phases.enter("fixture");
        let f = Fixture::with_session_count(None, 1).await;
        phases.enter("load");
        f.manager.load(&f.sessions[0].id, None).await.unwrap();
        phases.enter("native effective configuration");
        let mut native = f
            .manager
            .effective_configuration_observation(&f.sessions[0].id)
            .unwrap();
        let title = crate::model::session::AuxiliaryModelPolicy::Explicit {
            model: rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap(),
            profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
            request_params: serde_json::from_value(serde_json::json!({"title_payload": "exact"}))
                .unwrap(),
            max_output_tokens: Some(128),
        };
        native.effective_model.configured.auxiliary = title.clone();
        let mut title_invocation = native.effective_model.effective.clone().unwrap();
        title_invocation.model =
            rustx_declarations::model::catalog::ModelRef::parse("local/b").unwrap();
        title_invocation.max_output_tokens = 128;
        native.effective_model.auxiliary =
            Some(crate::model::session::AuxiliaryModelView::Explicit {
                effective: Box::new(title_invocation),
            });
        let mut inline_native = native.clone();
        inline_native.provenance.clear();
        inline_native.available_tools.clear();
        assert_eq!(
            source::bounded(&inline_native)
                .unwrap()
                .inline
                .unwrap()
                .effective_model
                .configured
                .auxiliary,
            title
        );
        native.effective_model.configured.request_params.insert(
            "large".into(),
            serde_json::Value::String("é\n".repeat(300_000)),
        );
        for index in 0..3000 {
            native.source_revisions.insert(
                std::path::PathBuf::from(format!("source-{index:05}")),
                "revision".repeat(8),
            );
        }
        phases.enter("bounded projection");
        let projection = source::bounded(&native).unwrap();
        assert!(projection.inline.is_none());
        assert_eq!(projection.fields.len(), 17);
        assert!(serde_json::to_vec(&projection).unwrap().len() < 786_432);
        phases.enter("field reconstruction");
        let mut reconstructed = serde_json::Map::new();
        for field in &projection.fields {
            let value = if let Some(value) = &field.value {
                value.clone()
            } else {
                let reference = field.reference.as_ref().unwrap();
                let mut bytes = Vec::new();
                let mut offset = 0;
                loop {
                    let chunk = source::read(&native, reference, offset, 65_536).unwrap();
                    bytes.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_base64)
                            .unwrap(),
                    );
                    let Some(next) = chunk.next_offset else {
                        break;
                    };
                    assert!(next > offset);
                    offset = next;
                }
                serde_json::from_slice(&bytes).unwrap()
            };
            let serde_json::Value::String(name) = serde_json::to_value(field.name).unwrap() else {
                panic!("field");
            };
            assert!(reconstructed.insert(name, value).is_none());
        }
        let reconstructed: crate::local_runtime::configuration::settings::EffectiveConfiguration =
            rustx_observation::structural_json::decode(serde_json::Value::Object(reconstructed))
                .unwrap();
        assert_eq!(reconstructed, native);
        phases.enter("source revisions pages");
        let mut offset = 0;
        let mut seen = 0;
        loop {
            let page = source::page(
                &native,
                &projection.revision,
                source::EffectiveFieldName::SourceRevisions,
                offset,
                32,
            )
            .unwrap();
            assert!(page.items.len() <= 32);
            assert!(serde_json::to_vec(&page).unwrap().len() < 786_432);
            seen += page.items.len();
            let Some(next) = page.next_offset else {
                break;
            };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(seen, native.source_revisions.len());
        phases.enter("expired and small collection evidence");
        let reference = projection
            .fields
            .iter()
            .find(|field| field.name == source::EffectiveFieldName::EffectiveModel)
            .unwrap()
            .reference
            .as_ref()
            .unwrap();
        native.adopted_binding += 1;
        assert_eq!(
            source::read(&native, reference, 0, 1).unwrap_err(),
            "source read cut expired"
        );
        native.effective_model.configured.request_params.clear();
        native.source_revisions.clear();
        for index in 0..33 {
            native
                .source_revisions
                .insert(std::path::PathBuf::from(format!("r{index}")), "v".into());
        }
        assert!(serde_json::to_vec(&native.source_revisions).unwrap().len() < 16_384);
        let small_many = source::bounded(&native).unwrap();
        assert!(small_many.inline.is_none());
        let field = small_many
            .fields
            .iter()
            .find(|field| field.name == source::EffectiveFieldName::SourceRevisions)
            .unwrap();
        assert!(field.value.is_none());
        assert!(field.reference.as_ref().unwrap().byte_length < 16_384);
        let page = source::page(
            &native,
            &small_many.revision,
            source::EffectiveFieldName::SourceRevisions,
            0,
            32,
        )
        .unwrap();
        assert_eq!(page.items.len(), 32);
        assert_eq!(page.next_offset, Some(32));
        phases.enter("close");
        f.close().await;
        phases.finish();
    })
    .await;
}

#[tokio::test]
async fn application_observation_yields_during_ingestion_and_survives_poll_cancellation() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        f.manager
            .reconcile_configuration(
                &crate::local_runtime::configuration::settings::SourceTarget::User,
            )
            .await
            .unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        let peer = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let manager = f.manager.clone();
        let (entered, held) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let ingestion = std::thread::spawn(move || {
            let _application = manager.applications.lock();
            entered.send(()).unwrap();
            released
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok()
        });
        held.await.unwrap();
        for _ in 0..2 {
            let notification = connection.next_notification();
            tokio::pin!(notification);
            assert!(futures_util::poll!(&mut notification).is_pending());
        }
        initialize(&peer).await;
        let released = release.send(()).is_ok();
        assert!(
            ingestion.join().unwrap(),
            "notification polling blocked ingestion"
        );
        assert!(released);
        assert!(matches!(
            connection.next_notification().await.notification,
            NotificationMethod::ConfigurationChanged { .. }
        ));
        connection.close();
        peer.close();
        f.close().await;
    })
    .await;
}
