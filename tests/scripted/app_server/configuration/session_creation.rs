#![allow(clippy::large_futures)]
use super::*;

#[cfg(target_os = "linux")]
#[path = "session_creation/skill_root_identity.rs"]
mod skill_root_identity;

#[cfg(target_os = "linux")]
mod paired_release;

#[cfg(target_os = "linux")]
mod plugin_packages;

#[cfg(target_os = "linux")]
mod skill_review_regressions;

#[cfg(target_os = "linux")]
mod skill_wss_rtt;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod shared_skill_readonly;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_bound_load_rechecks_user_revision_at_retained_publication() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let mut client = fixture.start_execution(0).await;
        let (entered, capture_ready) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        fixture.manager.configuration.test_hooks.insert(
            "before_bound_initial_publication",
            move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
            },
        );
        let loading = fixture.load(0);
        capture_ready.await.unwrap();
        let path = &fixture.manager.configuration.source_bindings().config_path;
        let mut document: toml::Table =
            toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        document.insert(
            "tool_deadline_policy".into(),
            toml::Value::Table(toml::from_str("hard_deadline_seconds = 23.456").unwrap()),
        );
        std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
        fixture
            .manager
            .reconcile_configuration(&SourceTarget::User)
            .await
            .unwrap();
        release.send(()).unwrap();
        loading.await.unwrap().unwrap();
        {
            let bindings = fixture
                .manager
                .sessions
                .configuration_bindings
                .lock()
                .unwrap();
            let binding = &bindings[&fixture.sessions[0].id];
            assert_eq!(
                binding
                    .config
                    .tool_deadline_policy
                    .hard_deadline_seconds
                    .unwrap()
                    .as_millis(),
                23_456
            );
        }
        client.kill().await.unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocked_bound_capture_leaves_other_source_transactions_available() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 2).await;
        fixture.load(0).await.unwrap().unwrap();
        let (release, released) = std::sync::mpsc::channel();
        let (entered, reading) = tokio::sync::oneshot::channel();
        fixture
            .manager
            .configuration
            .test_hooks
            .insert("before_bound_source_read", move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
            });
        let manager = fixture.manager.clone();
        let workspace = fixture.workspaces[0].clone();
        std::fs::write(
            workspace.join("rustx.toml"),
            "[tool_deadline_policy]\nhard_deadline_seconds = 34.567\n",
        )
        .unwrap();
        let mut reconciliation = tokio::spawn(async move {
            manager
                .reconcile_configuration(&SourceTarget::Workspace {
                    directory: workspace,
                })
                .await
        });
        tokio::select! {
            result = &mut reconciliation => panic!("capture completed before the read gate: {result:?}"),
            result = reading => result.unwrap(),
        }
        let unrelated = SourceTarget::Workspace {
            directory: fixture.workspaces[1].clone(),
        };
        fixture.manager.source_settings(&unrelated).await.unwrap();
        fixture
            .manager
            .reconcile_configuration(&unrelated)
            .await
            .unwrap();
        assert!(!reconciliation.is_finished());
        release.send(()).unwrap();
        reconciliation.await.unwrap().unwrap();
        {
            let state = fixture.manager.applications.lock();
            let applied = state.view(fixture.sessions[0].id.as_ref()).unwrap();
            assert!(applied.desired.input_revision.is_some(), "{applied:?}");
        }
        fixture.close().await;
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_source_application_identity_uses_exact_facts_not_projection() {
    use crate::local_runtime::configuration::{UserConfigManager, settings::SourceTarget};
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let mut f = Fixture::with_session_count(None, 0).await;
    let mut sources = f.manager.configuration.source_bindings().clone();
    let bytes = std::fs::read(&sources.config_path).unwrap();
    let parent = sources.config_path.parent().unwrap();
    let a = parent.join(OsString::from_vec(b"source-\xff.toml".to_vec()));
    let b = parent.join(OsString::from_vec(b"source-\xfe.toml".to_vec()));
    assert_eq!(a.to_string_lossy(), b.to_string_lossy());
    for path in [&a, &b] {
        std::fs::write(path, &bytes).unwrap();
    }
    sources.config_path = a.clone();
    f.manager.configuration = UserConfigManager::new(sources.clone()).unwrap();
    let target = SourceTarget::User;
    let projection = f
        .manager
        .configuration
        .read_source_settings(&target)
        .unwrap();
    assert_eq!(projection.user.path, a);
    assert!(projection.user.authored.is_some());
    assert!(serde_json::to_vec(&projection).is_err());
    let capture = |manager: &SessionRuntimeManager| {
        let mut state = manager.applications.lock();
        assert!(
            manager
                .capture_source_consumers(&mut state, &target)
                .is_empty()
        );
        state
            .view(&target.application_scope())
            .unwrap()
            .desired
            .input_revision
            .unwrap()
    };
    let original = capture(&f.manager);
    assert_eq!(original, capture(&f.manager));

    sources.runtime_root = sources.runtime_root.join("other-binding");
    f.manager.configuration = UserConfigManager::new(sources.clone()).unwrap();
    let other = f
        .manager
        .configuration
        .read_source_settings(&target)
        .unwrap();
    assert_ne!(projection.runtime_root, other.runtime_root);
    assert_eq!(original, capture(&f.manager));

    let mut changed = bytes.clone();
    changed.extend_from_slice(b"\n# changed authored bytes\n");
    std::fs::write(&a, changed).unwrap();
    assert_ne!(original, capture(&f.manager));
    std::fs::write(&a, &bytes).unwrap();
    assert_eq!(original, capture(&f.manager));
    sources.config_path = b;
    f.manager.configuration = UserConfigManager::new(sources).unwrap();
    assert_ne!(original, capture(&f.manager));
    let root = f.manager.configuration.resource_root(&target);
    std::fs::create_dir_all(&root).unwrap();
    let before_resource_change = capture(&f.manager);
    std::fs::write(root.join("AGENTS.md"), "new native instructions").unwrap();
    assert_ne!(before_resource_change, capture(&f.manager));
    assert!(f.manager.registry.0.lock().unwrap().entries.is_empty());
    assert_eq!(
        f.manager
            .sessions
            .list_sessions(None, 0, 32)
            .await
            .unwrap()
            .sessions,
        [] as [crate::local_runtime::session::SessionSummary; 0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue402_workspace_session_models_are_the_created_session_catalog() {
    use crate::local_runtime::configuration::settings::{SessionModelsView, SourceTarget};
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let directory = fixture.workspaces[0].clone();
        let workspace = SourceTarget::Workspace {
            directory: directory.clone(),
        };
        let user = fixture
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap();
        assert_eq!(user.session_models, None);

        let create = |cwd: std::path::PathBuf| {
            fixture.manager.create_session(SessionPersistentState {
                cwd,
                model: None,
                session_config: None,
                session_resources: None,
            })
        };
        create(directory.clone()).await.unwrap();
        let authored = std::fs::read_to_string(&user.user.path).unwrap();
        let document: toml::Value = toml::from_str(&authored).unwrap();
        let mut unpublished = document["models"]["local/a"].clone();
        unpublished["id"] = "unpublished".into();
        let mut layer = toml::Table::new();
        layer.insert(
            "models".into(),
            toml::Value::Table(toml::Table::from_iter([(
                "local/unpublished".into(),
                unpublished,
            )])),
        );
        std::fs::write(
            directory.join("rustx.toml"),
            format!(
                "[environment]\nRESIDENCY_SESSION = \"A\"\n{}",
                toml::to_string(&layer).unwrap()
            ),
        )
        .unwrap();
        let source = fixture.manager.source_settings(&workspace).await.unwrap();
        assert!(
            source
                .resolved
                .as_ref()
                .unwrap()
                .models
                .as_ref()
                .unwrap()
                .contains_key("local/unpublished")
        );
        let Some(SessionModelsView::Available {
            catalog,
            default_model,
        }) = source.session_models
        else {
            panic!("Workspace Session catalog: {:?}", source.session_models)
        };
        let listed: Vec<_> = catalog
            .models
            .iter()
            .map(|model| model.model.to_string())
            .collect();
        assert_eq!(listed, ["local/a", "local/b"]);
        assert_eq!(default_model.model.to_string(), "local/a");

        let created = create(directory).await.unwrap().session.id;
        fixture.manager.load(&created, None).await.unwrap();
        assert_eq!(
            fixture
                .manager
                .configuration_runtime(&created)
                .unwrap()
                .model_catalog(),
            catalog
        );

        let removed = fixture.workspaces[0].parent().unwrap().join("removed");
        std::fs::create_dir(&removed).unwrap();
        let mut missing_credentials = document["providers"]["local"].clone();
        missing_credentials["api_key"] = "$UNSET_FIXTURE_KEY".into();
        let mut unselectable = document["models"]["local/a"].clone();
        unselectable["provider"] = "unconfigured".into();
        unselectable["id"] = "unselectable".into();
        let fallback_layer = toml::Table::from_iter([
            (
                "agent".into(),
                toml::from_str("[model]\nmodel = 'local/missing'\n[model.auxiliary]\nmode = 'explicit'\nmodel = 'local/b'\n").unwrap(),
            ),
            (
                "providers".into(),
                toml::Value::Table(toml::Table::from_iter([("unconfigured".into(), missing_credentials)])),
            ),
            (
                "models".into(),
                toml::Value::Table(toml::Table::from_iter([("local/0-unselectable".into(), unselectable)])),
            ),
        ]);
        std::fs::write(removed.join("rustx.toml"), toml::to_string(&fallback_layer).unwrap()).unwrap();
        fixture
            .manager
            .register_workspace(
                removed.clone(),
                None,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        let fallback = fixture
            .manager
            .source_settings(&SourceTarget::Workspace { directory: removed.clone() })
            .await
            .unwrap();
        let Some(SessionModelsView::Available { default_model, .. }) = fallback.session_models else {
            panic!("missing primary should fall back to an available model");
        };
        assert_eq!(default_model.model.as_str(), "local/a");
        assert!(matches!(
            &default_model.auxiliary,
            crate::model::session::AuxiliaryModelPolicy::Explicit { model, .. }
                if model.as_str() == "local/b"
        ));
        let error = fixture.manager.create_session(SessionPersistentState {
            cwd: removed,
            model: Some(crate::model::session::SessionModelConfig::of(
                rustx_declarations::model::catalog::ModelRef::parse("local/0-unselectable").unwrap(),
            )),
            session_config: None,
            session_resources: None,
        }).await.unwrap_err();
        assert!(error.to_string().contains("UNSET_FIXTURE_KEY"), "{error}");

        let broken = fixture.workspaces[0].parent().unwrap().join("broken");
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(
            broken.join("rustx.toml"),
            "[agent.model]\nmodel = \"local/a\"\nprofile = \"missing-profile\"\n",
        )
        .unwrap();
        let count = || async {
            fixture
                .manager
                .sessions
                .list_sessions(None, 0, 32)
                .await
                .unwrap()
                .sessions
                .len()
        };
        fixture
            .manager
            .register_workspace(
                broken.clone(),
                None,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        let before = count().await;
        let source = fixture
            .manager
            .source_settings(&SourceTarget::Workspace {
                directory: broken.clone(),
            })
            .await
            .unwrap();
        let Some(SessionModelsView::Unavailable { diagnostic }) = source.session_models else {
            panic!(
                "broken Workspace Session catalog: {:?}",
                source.session_models
            )
        };
        assert!(diagnostic.contains("missing-profile"), "{diagnostic}");
        assert_eq!(count().await, before);
        assert!(create(broken).await.is_err());
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovered_roles_follow_new_session_models_after_catalog_deletion() {
    use crate::local_runtime::configuration::settings::{SessionModelsView, SourceTarget};
    use rustx_events::runtime::subagent::SubagentName;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 0).await;
        let directory = fixture.workspaces[0].clone();
        let target = SourceTarget::Workspace {
            directory: directory.clone(),
        };
        let agent = SubagentName::parse("reviewer").unwrap();
        let stable = SubagentName::parse("stable").unwrap();
        let agent_directory = directory.join(".agents/agents");
        std::fs::create_dir_all(&agent_directory).unwrap();
        std::fs::write(
            agent_directory.join("reviewer.md"),
            "---\ndescription: Review\n---\nReview changes",
        )
        .unwrap();
        std::fs::write(
            agent_directory.join("stable.md"),
            "---\ndescription: Review\n---\nReview changes",
        )
        .unwrap();
        let expected = [
            SubagentName::parse("explore").unwrap(),
            SubagentName::general_purpose(),
            agent.clone(),
            stable.clone(),
        ];

        let create = || {
            fixture.manager.create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: directory.clone(),
                model: None,
            })
        };
        let old_session = create().await.unwrap().session;
        let old = old_session.id;
        let old_binding = fixture
            .manager
            .sessions
            .configuration_bindings
            .lock()
            .unwrap()[&old]
            .clone();
        assert_eq!(old_binding.config.agent.agents, expected);
        assert!(fixture.manager.configuration_runtime(&old).is_none());

        let original_model = issue459_authored_a(&fixture).await;
        let source = fixture
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap();
        fixture
            .manager
            .write_source_settings(
                &SourceTarget::User,
                source.user.revision,
                SourceMutation::Config {
                    mutation: ConfigMutation::Model {
                        id: "local/a".into(),
                        authored: None,
                    },
                },
            )
            .await
            .unwrap();
        let source = fixture.manager.source_settings(&target).await.unwrap();
        let Some(SessionModelsView::Available {
            catalog,
            default_model,
        }) = source.session_models
        else {
            panic!("creation should use the updated catalog")
        };
        assert_eq!(default_model.model.as_str(), "local/b");
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].model.as_str(), "local/b");

        let new_session = create().await.unwrap().session;
        let created = new_session.id;
        fixture.manager.load(&created, None).await.unwrap();
        let current = fixture.manager.configuration_runtime(&created).unwrap();
        assert_eq!(current.model_catalog(), catalog);
        assert_eq!(current.model_view().configured.model.as_str(), "local/b");
        let binding = fixture
            .manager
            .sessions
            .configuration_bindings
            .lock()
            .unwrap()[&created]
            .clone();
        assert_eq!(binding.config.agent.agents, expected);
        assert!(binding.subagents.get(&agent).is_some());
        assert_eq!(old_binding.session_model().model.as_str(), "local/a");

        let mut changes = fixture.manager.configuration_changes();
        fixture.manager.load(&old, None).await.unwrap();
        let resumed = fixture.manager.configuration_runtime(&old).unwrap();
        while resumed.model_catalog() != catalog {
            changes.changed().await.unwrap();
        }
        let unavailable = resumed.model_view();
        assert_eq!(unavailable.configured.model.as_str(), "local/a");
        assert!(unavailable.unavailable.is_some());
        let (recovered, _) = fixture
            .manager
            .set_model(&old, *default_model)
            .await
            .unwrap();
        assert!(recovered.unavailable.is_none());
        assert_eq!(recovered.configured.model.as_str(), "local/b");

        fixture
            .manager
            .unload(&old_session.active_conversation_id)
            .await
            .unwrap();
        fixture
            .manager
            .unload(&new_session.active_conversation_id)
            .await
            .unwrap();
        assert!(fixture.manager.configuration_runtime(&old).is_none());
        assert!(fixture.manager.configuration_runtime(&created).is_none());
        write(
            &fixture,
            0,
            ConfigMutation::Model {
                id: "local/a".into(),
                authored: Some(original_model),
            },
        )
        .await;
        let restored = create().await.unwrap().session.id;
        let restored = fixture
            .manager
            .sessions
            .configuration_bindings
            .lock()
            .unwrap()[&restored]
            .clone();
        assert_eq!(restored.session_model().model.as_str(), "local/a");
        assert_eq!(restored.config.agent.agents, expected);
        let main = restored.inspection.main.as_ref().unwrap();
        assert_eq!(main.agents, expected);
        assert_ne!(
            main.agent_controls,
            [] as [crate::runtime::capability_inspection::ToolInspection; 0]
        );
        assert!(
            !restored
                .inspection
                .resource_diagnostics
                .iter()
                .any(|item| item.reason == "selected Agent model is unavailable")
        );
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hidden_default_models_and_providers_recover_creation_without_reselecting_existing_sessions()
 {
    use crate::local_runtime::configuration::settings::{
        CredentialEdit, ProviderWrite, SessionModelsView, SourceTarget,
    };
    Box::pin(bounded(async {
        for hide_provider in [false, true] {
            let fixture = Fixture::with_session_count(None, 0).await;
            let directory = fixture.workspaces[0].clone();
            let target = SourceTarget::Workspace {
                directory: directory.clone(),
            };
            let path = fixture
                .manager
                .configuration
                .source_bindings()
                .config_path
                .clone();
            let mut document: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let other = document["providers"]["local"].clone();
            document["providers"]
                .as_table_mut()
                .unwrap()
                .insert("other".into(), other);
            document["models"]["local/b"]["provider"] = "other".into();
            std::fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
            let create = || {
                fixture.manager.create_session(SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: directory.clone(),
                    model: None,
                })
            };
            let old = create().await.unwrap().session.id;
            fixture.manager.load(&old, None).await.unwrap();
            let runtime = fixture.manager.configuration_runtime(&old).unwrap();
            assert_eq!(runtime.model_view().configured.model.as_str(), "local/a");
            let authored = fixture
                .manager
                .source_settings(&SourceTarget::User)
                .await
                .unwrap()
                .user
                .authored
                .unwrap();
            let model_a = authored.models.as_ref().unwrap()["local/a"].clone();
            let model_b = authored.models.as_ref().unwrap()["local/b"].clone();
            let provider = authored.providers.as_ref().unwrap()["local"].clone();
            let toggle = |hidden| {
                if hide_provider {
                    ConfigMutation::Provider {
                        id: "local".into(),
                        authored: Some(ProviderWrite {
                            display_name: provider.display_name.clone(),
                            hidden,
                            icon: provider.icon.clone(),
                            protocol: provider.protocol,
                            base_url: provider.base_url.clone(),
                            credential: CredentialEdit::Retain,
                        }),
                    }
                } else {
                    let mut model = model_a.clone();
                    model.hidden = hidden;
                    ConfigMutation::Model {
                        id: "local/a".into(),
                        authored: Some(model),
                    }
                }
            };
            let mut changes = fixture.manager.configuration_changes();
            write(&fixture, 0, toggle(true)).await;
            let source = fixture.manager.source_settings(&target).await.unwrap();
            let Some(SessionModelsView::Available {
                catalog,
                default_model,
            }) = source.session_models
            else {
                panic!(
                    "a visible replacement must keep creation available: {:?}",
                    source.session_models
                );
            };
            assert_eq!(default_model.model.as_str(), "local/b");
            assert_eq!(
                catalog
                    .models
                    .iter()
                    .map(|model| model.model.as_str())
                    .collect::<Vec<_>>(),
                ["local/b"]
            );
            while runtime.model_catalog() != catalog {
                changes.changed().await.unwrap();
            }
            let retained = runtime.model_view();
            assert_eq!(retained.configured.model.as_str(), "local/a");
            assert!(retained.unavailable.is_none());
            assert_eq!(retained.effective.unwrap().model.as_str(), "local/a");
            let created = create().await.unwrap().session.id;
            fixture.manager.load(&created, None).await.unwrap();
            let created = fixture.manager.configuration_runtime(&created).unwrap();
            assert_eq!(created.model_view().configured.model.as_str(), "local/b");
            assert_eq!(created.model_catalog(), catalog);

            let mut hidden_b = model_b;
            hidden_b.hidden = true;
            write(
                &fixture,
                0,
                ConfigMutation::Model {
                    id: "local/b".into(),
                    authored: Some(hidden_b),
                },
            )
            .await;
            let empty = fixture.manager.source_settings(&target).await.unwrap();
            assert!(matches!(
                empty.session_models,
                Some(SessionModelsView::Unavailable { .. })
            ));
            assert!(
                create().await.is_err(),
                "all hidden is unavailable, never a hidden default"
            );

            let agents = directory.join(".agents/agents");
            std::fs::create_dir_all(&agents).unwrap();
            std::fs::write(
                agents.join("reviewer.md"),
                "---\ndescription: Review\nmodel: local/a\n---\nReview",
            )
            .unwrap();
            std::fs::write(directory.join("rustx.toml"), "[agent]\n").unwrap();
            write(&fixture, 0, toggle(false)).await;
            let restored = fixture.manager.source_settings(&target).await.unwrap();
            let Some(SessionModelsView::Available {
                catalog,
                default_model,
            }) = restored.session_models
            else {
                panic!("reenabling the authored default must restore creation");
            };
            assert_eq!(default_model.model.as_str(), "local/a");
            assert_eq!(catalog.models.len(), 1);
            let source: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(source["agent"]["model"]["model"].as_str(), Some("local/a"));
            let restored = create().await.unwrap().session.id;
            {
                let bindings = fixture
                    .manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap();
                assert_eq!(
                    bindings[&restored].config.agent.agents,
                    [
                        rustx_events::runtime::subagent::SubagentName::parse("explore").unwrap(),
                        rustx_events::runtime::subagent::SubagentName::general_purpose()
                    ]
                );
                assert!(
                    bindings[&restored]
                        .subagents
                        .get(&rustx_events::runtime::subagent::SubagentName::general_purpose())
                        .is_some()
                );
            }
            fixture.manager.load(&restored, None).await.unwrap();
            assert_eq!(
                fixture
                    .manager
                    .configuration_runtime(&restored)
                    .unwrap()
                    .model_view()
                    .configured
                    .model
                    .as_str(),
                "local/a"
            );
            fixture.close().await;
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue419_initial_model_commit_readback_admission_and_later_switch() {
    Box::pin(bounded(async {
        for explicit in [false, true] {
            let f = Fixture::with_session_count(None, 0).await;
            let selection = crate::model::session::SessionModelConfig::of(
                rustx_declarations::model::catalog::ModelRef::parse(if explicit {
                    "local/b"
                } else {
                    "local/a"
                })
                .unwrap(),
            );
            let created = f
                .manager
                .create_session(SessionPersistentState {
                    session_config: None,
                    session_resources: None,
                    cwd: f.workspaces[0].clone(),
                    model: explicit.then(|| selection.clone()),
                })
                .await
                .unwrap();
            assert!(created.durability_diagnostic.is_none());
            assert!(f.manager.registry.0.lock().unwrap().entries.is_empty());
            assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
            let persisted =
                std::fs::read_to_string(f.archive_root.join("sessions/catalog.json")).unwrap();
            assert!(persisted.contains(&selection.model.to_string()));
            assert_eq!(
                f.manager
                    .sessions
                    .read_settings(&created.session.id)
                    .await
                    .unwrap()
                    .1
                    .model,
                Some(selection.clone())
            );
            let managed = f.manager.load(&created.session.id, None).await.unwrap();
            let runtime = f
                .manager
                .configuration_runtime(&created.session.id)
                .unwrap();
            assert_eq!(runtime.model_view().configured, selection);
            runtime.submit_inbound(input("request-A")).await.unwrap();
            f.gates[0].wait_entered().await;
            let before = managed.client().checkpoint().unwrap().snapshot;
            assert_eq!(
                before
                    .attempt
                    .as_ref()
                    .unwrap()
                    .model
                    .as_ref()
                    .unwrap()
                    .primary
                    .model,
                selection.model
            );
            let later = crate::model::session::SessionModelConfig::of(
                rustx_declarations::model::catalog::ModelRef::parse(if explicit {
                    "local/a"
                } else {
                    "local/b"
                })
                .unwrap(),
            );
            assert!(
                f.manager
                    .set_model(&created.session.id, later.clone())
                    .await
                    .is_ok(),
                "live selection commits while the running Attempt retains its snapshot"
            );
            let after = managed.client().checkpoint().unwrap().snapshot;
            assert_eq!(before.attempt.unwrap().model, after.attempt.unwrap().model);
            let mut settlement = SettlementReceiptWait::capture(&runtime);
            f.gates[0].release();
            settlement.wait().await;
            assert_eq!(runtime.model_view().configured, later);
            f.manager
                .unload(&created.session.active_conversation_id)
                .await
                .unwrap();
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue419_omitted_intent_uses_native_default_at_creation_not_draft_projection() {
    use crate::local_runtime::configuration::settings::{SessionModelsView, SourceTarget};
    Box::pin(bounded(async {
        let f = Fixture::with_session_count(None, 0).await;
        let target = SourceTarget::Workspace {
            directory: f.workspaces[0].clone(),
        };
        let projected = f.manager.source_settings(&target).await.unwrap();
        let Some(SessionModelsView::Available { default_model, .. }) = projected.session_models
        else {
            panic!()
        };
        assert_eq!(default_model.model.to_string(), "local/a");
        let path = f
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap()
            .user
            .path;
        let mut document: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        document["agent"]["model"]["model"] = "local/b".into();
        std::fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
        f.manager.reconcile_configuration(&target).await.unwrap();
        source_settled(&f, &target).await;
        let created = f
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: f.workspaces[0].clone(),
                model: None,
            })
            .await
            .unwrap();
        assert_eq!(
            f.manager
                .sessions
                .read_settings(&created.session.id)
                .await
                .unwrap()
                .1
                .model
                .unwrap()
                .model
                .to_string(),
            "local/b"
        );
        let runtime = f.manager.load(&created.session.id, None).await.unwrap();
        let native = f
            .manager
            .configuration_runtime(&created.session.id)
            .unwrap();
        native.submit_inbound(input("request-A")).await.unwrap();
        f.gates[0].wait_entered().await;
        assert_eq!(
            runtime
                .client()
                .checkpoint()
                .unwrap()
                .snapshot
                .attempt
                .unwrap()
                .model
                .unwrap()
                .primary
                .model
                .to_string(),
            "local/b"
        );
        let mut settlement = SettlementReceiptWait::capture(&native);
        f.gates[0].release();
        settlement.wait().await;
        f.manager
            .unload(&created.session.active_conversation_id)
            .await
            .unwrap();
    }))
    .await;
}

#[tokio::test]
async fn issue419_rejected_explicit_model_does_not_publish_or_substitute() {
    let f = Fixture::with_session_count(None, 0).await;
    let result = f
        .manager
        .create_session(SessionPersistentState {
            session_config: None,
            session_resources: None,
            cwd: f.workspaces[0].clone(),
            model: Some(crate::model::session::SessionModelConfig::of(
                rustx_declarations::model::catalog::ModelRef::parse("local/missing").unwrap(),
            )),
        })
        .await;
    assert!(result.is_err());
    assert_eq!(
        f.manager
            .sessions
            .list_sessions(None, 0, 32)
            .await
            .unwrap()
            .sessions,
        [] as [crate::local_runtime::session::SessionSummary; 0]
    );
    assert!(f.manager.registry.0.lock().unwrap().entries.is_empty());
    assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue422_creation_binding_precedes_multi_client_visibility() {
    use crate::app_server::{connection::AppServerConnection, protocol::*};
    use crate::local_runtime::configuration::settings::SourceTarget;
    Box::pin(bounded(async {
        for uncertain in [false, true] {
            let f = Fixture::with_session_count(None, 1).await;
            f.manager.load(&f.sessions[0].id, None).await.unwrap();
            f.manager
                .source_settings(&SourceTarget::Workspace {
                    directory: f.workspaces[0].clone(),
                })
                .await
                .unwrap();
            let creator = AppServerConnection::new(f.host.clone());
            let observer = AppServerConnection::new(f.host.clone());
            super::super::protocol::initialize(&creator).await;
            super::super::protocol::initialize(&observer).await;
            let gate = Arc::new(crate::runtime::driver::Gate::default());
            let release = gate.arm_scoped();
            *f.manager.sessions.create_gate.lock().unwrap() = Some(gate.clone());
            let (visible, visibility) = tokio::sync::oneshot::channel();
            let (finish, finishing) = std::sync::mpsc::channel();
            f.manager
                .configuration
                .test_hooks
                .insert("create_after_visibility", move || {
                    visible.send(()).unwrap();
                    finishing.recv().unwrap();
                });
            let cwd = f.workspaces[0].clone();
            let create = tokio::spawn(async move {
                super::super::protocol::call(
                    &creator,
                    1,
                    Method::SessionCreate {
                        input_references: None,
                        dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
                        settings: SessionPersistentState {
                            cwd,
                            model: None,
                            session_config: None,
                            session_resources: None,
                        },
                    },
                )
                .await
            });
            tokio::task::spawn_blocking(move || gate.wait_entered())
                .await
                .unwrap();
            assert_eq!(
                f.manager
                    .sessions
                    .configuration_bindings
                    .lock()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                f.manager
                    .sessions
                    .list_sessions(None, 0, 32)
                    .await
                    .unwrap()
                    .sessions
                    .len(),
                1
            );
            let path = f
                .manager
                .source_settings(&SourceTarget::User)
                .await
                .unwrap()
                .user
                .path;
            let mut document: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let instructions_a = f
                .manager
                .source_settings(&SourceTarget::User)
                .await
                .unwrap()
                .global_guidance
                .unwrap()
                .authored
                .unwrap_or_default();
            document["agent"]["model"]["model"] = "local/b".into();
            set_file_guidance(&f, "configuration B");
            std::fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
            let source = SourceTarget::Workspace {
                directory: f.workspaces[0].clone(),
            };
            f.manager.reconcile_configuration(&source).await.unwrap();
            source_settled(&f, &source).await;
            settled(&f, 0).await;
            let workspace = f
                .manager
                .registered_workspace(&f.workspaces[0])
                .unwrap()
                .unwrap();
            let observation = f.manager.workspace_observation(workspace.id).await.unwrap();
            let endpoint = observation.endpoint().unwrap();
            let fresh = f
                .manager
                .applications
                .lock()
                .registered_creation_source(&endpoint)
                .unwrap()
                .clone();
            assert_eq!(
                fresh.config.agent.model.as_ref().unwrap().model.as_str(),
                "local/b"
            );
            assert_eq!(guidance(&fresh.project_context_files), "configuration B");
            if uncertain {
                f.manager
                    .sessions
                    .catalog
                    .lock()
                    .await
                    .arm_write_fault_after_rename();
            }
            drop(release);
            visibility.await.unwrap();
            let id = loop {
                if let NotificationMethod::SummaryInvalidated {
                    session_id,
                    catalog_changed: true,
                } = observer.next_notification().await.notification
                {
                    break session_id;
                }
            };
            let MethodResult::Sessions { sessions, .. } = super::super::protocol::call(
                &observer,
                2,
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
            assert_eq!(sessions.len(), 2);
            assert!(sessions.iter().any(|session| session.id == id));
            let retained = f.manager.sessions.configuration_bindings.lock().unwrap()[&id].clone();
            assert_eq!(retained.session_model().model.to_string(), "local/a");
            assert_ne!(guidance(&retained.project_context_files), "configuration B");
            assert_eq!(guidance(&retained.project_context_files), instructions_a);
            let MethodResult::Attached { target, .. } = super::super::protocol::call(
                &observer,
                3,
                Method::SessionAttach {
                    thread_id: f
                        .manager
                        .sessions
                        .read_session(&id)
                        .await
                        .unwrap()
                        .active_conversation_id,
                },
            )
            .await
            else {
                panic!()
            };
            let runtime = f.manager.configuration_runtime(&id).unwrap();
            assert_eq!(
                guidance(runtime.runtime_resources().project_context_files()),
                guidance(&retained.project_context_files)
            );
            assert_eq!(runtime.model_view().configured, *retained.session_model());
            assert!(!create.is_finished());
            let publication = f.manager.probe(&target.conversation_id);
            publication.before_catalog_publication.arm();
            finish.send(()).unwrap();
            let MethodResult::SessionTransition {
                session,
                durability_diagnostic,
                ..
            } = create.await.unwrap()
            else {
                panic!()
            };
            assert_eq!(session.id, id);
            assert_eq!(
                f.manager
                    .probe(&session.active_conversation_id)
                    .compositions
                    .load(Ordering::SeqCst),
                1
            );
            assert_eq!(
                f.manager.load(&id, None).await.unwrap().incarnation_id(),
                target.runtime_incarnation
            );
            assert_eq!(durability_diagnostic.is_some(), uncertain);
            publication.before_catalog_publication.entered().await;
            assert_eq!(
                f.manager.sessions.configuration_bindings.lock().unwrap()[&id].binding_revision,
                retained.binding_revision
            );
            assert_eq!(runtime.model_view().configured, *retained.session_model());
            assert_eq!(
                guidance(runtime.runtime_resources().project_context_files()),
                guidance(&retained.project_context_files)
            );
            publication.before_catalog_publication.release();
            let application = session_applied(&f, &id).await;
            assert_eq!(
                application.units[&ApplyUnit::Instructions],
                UnitApplication::Applied
            );
            let published = f.manager.sessions.configuration_bindings.lock().unwrap()[&id].clone();
            assert!(published.binding_revision > retained.binding_revision);
            assert_eq!(
                runtime.configuration_cut().binding_revision,
                published.binding_revision
            );
            assert_eq!(runtime.model_view().configured, *retained.session_model());
            assert_eq!(
                guidance(runtime.runtime_resources().project_context_files()),
                "configuration B"
            );
            assert_eq!(
                f.manager.load(&id, None).await.unwrap().incarnation_id(),
                target.runtime_incarnation
            );
            super::super::protocol::call(&observer, 4, Method::SessionDetach { target }).await;
            f.close().await;
        }
    }))
    .await;
}

#[tokio::test]
async fn issue422_creation_previsibility_failure_removes_provisional_binding() {
    let f = Fixture::with_session_count(None, 0).await;
    let log = f.manager.sessions.summary_invalidations();
    let frontier = log.frontier();
    f.manager
        .sessions
        .catalog
        .lock()
        .await
        .arm_write_fault_before_rename();
    assert!(
        f.manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: f.workspaces[0].clone(),
                model: None
            })
            .await
            .is_err()
    );
    assert!(
        f.manager
            .sessions
            .configuration_bindings
            .lock()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        f.manager
            .sessions
            .list_sessions(None, 0, 32)
            .await
            .unwrap()
            .sessions,
        [] as [crate::local_runtime::session::SessionSummary; 0]
    );
    assert_eq!(log.next_after(frontier), None);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stdio_preserves_node_specifiers_and_validates_the_client_script_path() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{Method, MethodResult};
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::mcp_probe::McpProbeOutcome;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let directory = &fixture.workspaces[0];
        let agents = directory.join(".agents");
        std::fs::create_dir_all(&agents).unwrap();
        let document = br#"
[mcp_servers.inspect]
command = "../node"
cwd = ".."
args = ["--require", "dotenv/config", "--require", "./preload", "../client-input.txt", "--model=gpt-4.1-mini", "--config=production", "--input", "../explicit-input.txt"]
"#;
        std::fs::write(agents.join("mcp.toml"), document).unwrap();
        std::fs::write(agents.join("preload.js"), "'use strict';\n").unwrap();
        let input = directory.join("client-input.txt");
        std::fs::write(&input, "Client file contents\n").unwrap();
        let explicit_input = directory.join("explicit-input.txt");
        std::fs::write(&explicit_input, "Declared input\n").unwrap();
        let peer = directory.join("fixture-peer");
        std::fs::write(
            &peer,
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > observed-argv\n/bin/cat \"$5\" \"$9\" >> observed-argv\n",
        )
        .unwrap();
        std::fs::set_permissions(&peer, std::fs::Permissions::from_mode(0o700)).unwrap();
        symlink("fixture-peer", directory.join("node")).unwrap();
        let mut client = fixture.start_execution(0).await;
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let request = || Method::McpProbe {
            target: SourceTarget::Workspace {
                directory: directory.clone(),
            },
            execution_session: Some(fixture.sessions[0].id.clone()),
            id: crate::runtime::identity::McpServerId::new("inspect"),
            expected_revision: crate::local_runtime::settings::revision(Some(document)),
        };
        let MethodResult::McpProbe { result } = call(&connection, 1, request()).await else {
            panic!("Workspace stdio probe");
        };
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        let observed = directory.join("observed-argv");
        assert_eq!(
            std::fs::read_to_string(&observed).unwrap(),
            format!(
                "--require\ndotenv/config\n--require\n{}\n{}\n--model=gpt-4.1-mini\n--config=production\n--input\n{}\nClient file contents\nDeclared input\n",
                agents.join("preload").display(),
                input.display(),
                explicit_input.display()
            )
        );
        std::fs::remove_file(&observed).unwrap();
        std::fs::remove_file(explicit_input).unwrap();
        let MethodResult::McpProbe { result } = call(&connection, 2, request()).await else {
            panic!("Workspace stdio probe with missing explicit input");
        };
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        assert!(!observed.exists(), "missing explicit input must prevent physical launch");
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stdio_preserves_unknown_python_option_value_and_validates_script() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{Method, MethodResult};
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::mcp_probe::McpProbeOutcome;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let directory = &fixture.workspaces[0];
        let agents = directory.join(".agents");
        std::fs::create_dir_all(&agents).unwrap();
        let document = br#"
[mcp_servers.inspect]
command = "python3"
cwd = ".."
args = ["--check-hash-based-pycs", "always", "../server.py"]
"#;
        std::fs::write(agents.join("mcp.toml"), document).unwrap();
        let script = directory.join("server.py");
        std::fs::write(
            &script,
            "from pathlib import Path\nPath('observed').write_text('executed')\n",
        )
        .unwrap();
        let mut client = fixture.start_execution(0).await;
        let invalid_document = br#"
[mcp_servers.inspect]
command = "python3"
cwd = ".."
args = ["--", "server.py"]
"#;
        std::fs::write(agents.join("mcp.toml"), invalid_document).unwrap();
        let host_result = fixture
            .manager
            .inspect_mcp_source(
                SourceTarget::Workspace {
                    directory: directory.clone(),
                },
                crate::local_runtime::session_runtime_manager::SourceCatalogExecution::Session(
                    Some(fixture.sessions[0].id.clone()),
                ),
                crate::runtime::identity::McpServerId::new("inspect"),
                crate::local_runtime::settings::revision(Some(invalid_document)),
                None,
                (),
            )
            .await;
        assert!(matches!(
            host_result,
            Err(crate::local_runtime::configuration::settings::SettingsError::Invalid)
        ));
        assert!(
            !directory.join("observed").exists(),
            "Host must refuse before launch"
        );
        std::fs::write(agents.join("mcp.toml"), document).unwrap();
        let scope = fixture.manager.execution_scope(&fixture.sessions[0].id);
        let binding = scope.bind_stdio_mcp(directory).unwrap();
        let cancellation = rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
        );
        let reply = binding
            .exchange(
                rustx_execution_protocol::mcp::Request::Open {
                    key: binding.key.clone(),
                    source_id: "direct-test".into(),
                    launch: rustx_execution_protocol::mcp::Launch {
                        program: "/usr/bin/python3".into(),
                        args: vec!["--".into(), "server.py".into()],
                        cwd: std::path::PathBuf::new(),
                        environment: std::collections::BTreeMap::new(),
                        root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
                    },
                },
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                &cancellation,
            )
            .await
            .unwrap();
        assert!(matches!(
            reply,
            rustx_execution_protocol::mcp::Reply::Failed(
                rustx_execution_protocol::mcp::Failure::Invalid
            )
        ));
        assert!(
            !directory.join("observed").exists(),
            "Client must refuse before spawning the interpreter"
        );
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let request = || Method::McpProbe {
            target: SourceTarget::Workspace {
                directory: directory.clone(),
            },
            execution_session: Some(fixture.sessions[0].id.clone()),
            id: crate::runtime::identity::McpServerId::new("inspect"),
            expected_revision: crate::local_runtime::settings::revision(Some(document)),
        };
        let MethodResult::McpProbe { result } = call(&connection, 1, request()).await else {
            panic!("Workspace stdio probe");
        };
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        let observed = directory.join("observed");
        assert_eq!(std::fs::read_to_string(&observed).unwrap(), "executed");
        std::fs::remove_file(&observed).unwrap();
        std::fs::remove_file(&script).unwrap();
        let MethodResult::McpProbe { result } = call(&connection, 2, request()).await else {
            panic!("Workspace stdio probe with missing script");
        };
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        assert!(
            !observed.exists(),
            "missing script must prevent physical launch"
        );
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabled_workflow_missing_agent_does_not_block_session_creation() {
    let fixture = Fixture::with_session_count(None, 0).await;
    let directory = fixture.workspaces[0].clone();
    let workflow = directory.join(".agents/workflows/review.yaml");
    std::fs::create_dir_all(workflow.parent().unwrap()).unwrap();
    let schema = serde_json::json!({"type":"object","properties":{},"additionalProperties":false});
    std::fs::write(&workflow, serde_json::to_string(&serde_json::json!({
        "description":"Unavailable reviewer", "block":{"input":schema,"nodes":{
            "start":{"type":"start"},
            "review":{"type":"agent","profile":"missing","task":[{"type":"literal","value":"Review"}],"output":{"type":"json_schema","schema":schema}},
            "done":{"type":"return","outputs":[]}},"edges":[{"from":"start","to":"review"},{"from":"review","to":"done"}]}
    })).unwrap()).unwrap();
    std::fs::write(directory.join("rustx.toml"), "").unwrap();
    let session = fixture
        .manager
        .create_session(SessionPersistentState {
            session_config: None,
            session_resources: None,
            cwd: directory.clone(),
            model: None,
        })
        .await
        .unwrap();
    let loaded = fixture
        .manager
        .load(&session.session.id, None)
        .await
        .unwrap();
    let resources = loaded.inspect_runtime().unwrap().runtime_resources();
    assert!(resources.workflows().enabled_exposures().is_empty());
    let id = rustx_transcript::runtime::workflow::WorkflowId::parse("review").unwrap();
    assert!(matches!(&resources.workflows().entries()[&id].admission,
        crate::runtime::workflow::WorkflowAdmission::Disabled(diagnostics)
        if diagnostics.iter().any(|diagnostic| matches!(&diagnostic.reason,
            crate::runtime::workflow::WorkflowDependencyFailure::Agent(
                crate::runtime::agent_profile::AgentProfileDiagnostic::AgentUnavailable { .. })) )));
    assert_eq!(
        std::fs::read_to_string(directory.join("rustx.toml")).unwrap(),
        ""
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unresolved_workflow_external_sources_do_not_block_session_creation_or_reload() {
    use crate::runtime::workflow::WorkflowAdmission;
    for case in ["missing", "failed_mcp", "failed_python", "missing_agent"] {
        let fixture = Fixture::with_session_count(None, 0).await;
        let directory = fixture.workspaces[0].clone();
        let agents = directory.join(".agents");
        std::fs::create_dir_all(agents.join("workflows")).unwrap();
        let source = if case == "failed_python" {
            let package = agents.join("tools/broken");
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("server.py"),
                "raise RuntimeError('unusable')\n",
            )
            .unwrap();
            "python:broken"
        } else {
            "absent"
        };
        if case == "failed_mcp" {
            std::fs::write(
                agents.join("mcp.toml"),
                format!(
                    "[mcp_servers.absent]\ntype = 'stdio'\ncommand = {:?}\n",
                    directory.join("missing-mcp-executable").to_str().unwrap()
                ),
            )
            .unwrap();
        }
        let schema =
            serde_json::json!({"type":"object","properties":{},"additionalProperties":false});
        let mut nodes = serde_json::json!({"start":{"type":"start"},
            "external":{"type":"tool","selector":{"origin":"source","source_id":source,"name":"inspect"},"arguments":{"type":"literal","value":{}},"result":{"type":"text"}},
            "done":{"type":"return","outputs":[]}});
        let mut edges =
            serde_json::json!([{"from":"start","to":"external"},{"from":"external","to":"done"}]);
        if case == "missing_agent" {
            nodes["review"] = serde_json::json!({"type":"agent","profile":"missing","task":[{"type":"literal","value":"Review"}],"output":{"type":"text"}});
            edges = serde_json::json!([{"from":"start","to":"external"},{"from":"external","to":"review"},{"from":"review","to":"done"}]);
        }
        std::fs::write(agents.join("workflows/inspect.yaml"), serde_json::to_string(&serde_json::json!({
            "description":"Optional external inspection", "block":{"input":schema,"nodes":nodes,"edges":edges}
        })).unwrap()).unwrap();
        let configuration = "";
        std::fs::write(directory.join("rustx.toml"), configuration).unwrap();
        let created = fixture
            .manager
            .create_session(SessionPersistentState {
                session_config: None,
                session_resources: None,
                cwd: directory.clone(),
                model: None,
            })
            .await
            .unwrap();
        for reload in [false, true] {
            if reload {
                fixture
                    .manager
                    .unload(&created.session.active_conversation_id)
                    .await
                    .unwrap();
            }
            let loaded = fixture
                .manager
                .load(&created.session.id, None)
                .await
                .unwrap();
            let resources = loaded.inspect_runtime().unwrap().runtime_resources();
            assert!(
                resources.workflows().enabled_exposures().is_empty(),
                "{case}, reload={reload}"
            );
            let id = rustx_transcript::runtime::workflow::WorkflowId::parse("inspect").unwrap();
            let admission = &resources.workflows().entries()[&id].admission;
            match case {
                "failed_mcp" | "failed_python" => assert!(
                    matches!(admission, WorkflowAdmission::Unprepared(diagnostics) if !diagnostics.is_empty()),
                    "{case}, reload={reload}: {admission:?}"
                ),
                _ => assert!(
                    matches!(admission, WorkflowAdmission::Disabled(diagnostics) if !diagnostics.is_empty()),
                    "{case}, reload={reload}: {admission:?}"
                ),
            }
            assert_eq!(
                std::fs::read_to_string(directory.join("rustx.toml")).unwrap(),
                configuration
            );
        }
        fixture.close().await;
    }
}

#[cfg(target_os = "linux")]
fn workspace_overlay_launcher(
    mount: &std::path::Path,
    workspace: &std::path::Path,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let launcher = mount.join("client");
    let staged = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    std::os::unix::fs::symlink(staged, mount.join("client-real")).unwrap();
    std::os::unix::fs::symlink(workspace, mount.join("workspace")).unwrap();
    std::fs::write(
        &launcher,
        r#"#!/bin/sh
set -eu
bin=${0%/*}
workspace=$(readlink "$bin/workspace")
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --dev /dev --tmpfs "${workspace%/*}" --dir "$HOME" --bind "$bin/physical" "$workspace" -- "$bin/client-real" "$@"
"#,
    ).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    launcher
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_skill_shared_root_survives_client_cleanup() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = home.join("rustx/.agents/skills/shared");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: shared\ndescription: shared Skill\n---\nbody\n",
        )
        .unwrap();
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        let resources = runtime.runtime_resources();
        let skill = resources
            .capability()
            .skills()
            .catalog_entries()
            .iter()
            .find(|entry| entry.name == "shared")
            .unwrap();
        assert_eq!(
            std::path::Path::new(&skill.location),
            package.join("SKILL.md")
        );
        assert!(!home.join("rustx/.agents/skills/.rustx-sync").exists());
        fixture.close().await;
        let _ = client.kill().await;
        assert!(package.join("SKILL.md").is_file());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
#[allow(
    clippy::too_many_lines,
    reason = "one multi-bind filesystem view and cache lifetime proof"
)]
async fn user_skill_sync_uses_separate_home_view_and_preserves_live_versions() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 4).await;
        let home = fixture.manager.configuration.source_bindings().home_directory.clone();
        let package = home.join("rustx/.agents/skills/global");
        std::fs::create_dir_all(package.join("scripts")).unwrap();
        let marker = package.join("SKILL.md");
        std::fs::write(&marker, format!("---\nname: global\ndescription: Global Skill\n---\nfirst\n{}", "x".repeat(1024 * 1024 + 1))).unwrap();
        std::fs::write(package.join("scripts/run"), "first attachment").unwrap();
        let collection = package.parent().unwrap();
        let oversized = collection.join("oversized");
        std::fs::create_dir_all(&oversized).unwrap();
        std::fs::write(oversized.join("SKILL.md"), "---\nname: oversized\ndescription: excluded\n---\n").unwrap();
        std::fs::File::create(oversized.join("large"))
            .unwrap().set_len(513 * 1024 * 1024).unwrap();
        std::fs::write(collection.join(".ignore"), "oversized/\n").unwrap();
        let malformed = collection.join("malformed");
        std::fs::create_dir_all(&malformed).unwrap();
        std::fs::write(malformed.join("SKILL.md"), "---\nname: malformed\n---\n").unwrap();
        nix::unistd::mkfifo(&malformed.join("attachment"), nix::sys::stat::Mode::S_IRUSR).unwrap();
        let physical = tempfile::Builder::new().prefix("rustx-skill-client-").tempdir_in("/dev/shm").unwrap();
        assert_ne!(std::fs::metadata(&home).unwrap().dev(), std::fs::metadata(physical.path()).unwrap().dev());
        let mount = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(physical.path(), mount.path().join("client-home")).unwrap();
        let binary = std::env::current_exe().unwrap().with_file_name("rustx-execution-client");
        std::os::unix::fs::symlink(binary, mount.path().join("client-real")).unwrap();
        let launcher = mount.path().join("client");
        std::fs::write(&launcher, r#"#!/bin/sh
set -eu
bin=${0%/*}
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --bind "$bin/client-home" "$HOME" --dev /dev -- "$bin/client-real" "$@"
"#).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let catalog_path = |index: usize| {
            let runtime = fixture.manager.configuration_runtime(&fixture.sessions[index].id).unwrap();
            let resources = runtime.runtime_resources();
            std::path::PathBuf::from(&resources.capability().skills().catalog_entries().iter().find(|entry| entry.name == "global").unwrap().location)
        };
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture.manager.configuration_runtime(&fixture.sessions[0].id).unwrap();
        assert!(runtime.runtime_resources().capability().skills().diagnostics().iter().any(|diagnostic| matches!(
            diagnostic,
            crate::skills::SkillDiagnostic::PackageInvalid { source: rustx_packages::skills::source::SkillSource::User, package, .. }
                if package.ends_with("malformed/SKILL.md")
        )));
        let retained = runtime.runtime_resources();
        let refresh = async |index: usize| {
            let source = crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                directory: fixture.workspaces[index].clone(),
            };
            fixture.manager.reconcile_configuration(&source).await.unwrap();
            source_settled(&fixture, &source).await;
            applied(&fixture, index).await;
        };
        let first = catalog_path(0);
        assert!(first.starts_with(home.join("rustx/.agents/skills/.rustx-sync")));
        let first_physical = physical.path().join(first.strip_prefix(&home).unwrap());
        assert!(std::fs::read_to_string(&first_physical).unwrap().contains("first"));
        let first_asset = first_physical.parent().unwrap().join("scripts/run");
        assert_eq!(std::fs::read_to_string(&first_asset).unwrap(), "first attachment");
        std::fs::write(package.join("scripts/run"), "changed attachment").unwrap();
        fixture.load(1).await.unwrap().unwrap();
        assert_eq!(catalog_path(1), first);
        assert_eq!(std::fs::read_to_string(&first_asset).unwrap(), "first attachment");
        std::fs::remove_file(&first_physical).unwrap();
        refresh(0).await;
        fixture.load(2).await.unwrap().unwrap();
        let repaired = catalog_path(2);
        assert_ne!(repaired, first);
        let repaired_physical = physical.path().join(repaired.strip_prefix(&home).unwrap());
        assert_eq!(std::fs::read_to_string(repaired_physical.parent().unwrap().join("scripts/run")).unwrap(), "changed attachment");
        std::fs::write(&marker, "---\nname: global\ndescription: Global Skill\n---\nsecond\n").unwrap();
        refresh(1).await;
        fixture.load(3).await.unwrap().unwrap();
        let second = catalog_path(3);
        assert_ne!(second, repaired);
        let second_physical = physical.path().join(second.strip_prefix(&home).unwrap());
        assert!(std::fs::read_to_string(second_physical).unwrap().contains("second"));
        assert_eq!(std::fs::read_to_string(&first_asset).unwrap(), "first attachment");
        drop(retained);
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
        assert!(marker.is_file());
    })).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn user_skill_shared_root_uses_the_clients_different_path_spelling() {
    use std::os::unix::fs::PermissionsExt as _;
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture.manager.configuration.source_bindings().home_directory.clone();
        let package = home.join("rustx/.agents/skills/shared-alias");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("SKILL.md"), "---\nname: shared-alias\ndescription: Shared root\n---\nbody\n").unwrap();
        let mount = tempfile::tempdir().unwrap();
        let client_home = mount.path().join("client-home");
        std::fs::create_dir(&client_home).unwrap();
        let binary = std::env::current_exe().unwrap().with_file_name("rustx-execution-client");
        std::os::unix::fs::symlink(binary, mount.path().join("client-real")).unwrap();
        let launcher = mount.path().join("client");
        std::fs::write(&launcher, r#"#!/bin/sh
set -eu
bin=${0%/*}
server_home=$HOME
export HOME="$bin/client-home"
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --bind "$server_home" "$HOME" --dev /dev -- "$bin/client-real" "$@"
"#).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture.manager.configuration_runtime(&fixture.sessions[0].id).unwrap();
        let resources = runtime.runtime_resources();
        let skill = resources.capability().skills().catalog_entries().iter().find(|entry| entry.name == "shared-alias").unwrap();
        assert_eq!(std::path::Path::new(&skill.location), client_home.join("rustx/.agents/skills/shared-alias/SKILL.md"));
        assert!(!home.join("rustx/.agents/skills/.rustx-sync").exists());
        fixture.close().await;
        let _ = client.kill().await;
        assert!(package.join("SKILL.md").is_file());
    })).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn bound_configuration_load_and_reconcile_without_any_server_workspace_directory() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{ErrorData, Method, MethodResult},
    };
    use crate::local_runtime::configuration::settings::SourceTarget;
    use base64::Engine as _;
    use rustx_events::runtime::subagent::SubagentName;
    use rustx_transcript::runtime::workflow::WorkflowId;
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let unbound = fixture.manager.sessions.create_session(
            crate::local_runtime::session::SessionPersistentState::from_input(
                &crate::local_runtime::configuration::SessionConfigInput::new(workspace.clone()),
            ),
        ).await.unwrap().session.id;
        let mount = tempfile::tempdir().unwrap();
        let physical = mount.path().join("physical");
        std::fs::rename(workspace, &physical).unwrap();
        let document = physical.join("rustx.toml");
        let write_config = |millis| {
            let deadline = rustx_execution_protocol::Seconds::from_millis(millis);
            std::fs::write(&document, format!(
                "[tool_deadline_policy]\nhard_deadline_seconds={deadline}\n"
            )).unwrap();
        };
        write_config(23_456);
        let agent_dir = physical.join(".agents/agents");
        let workflow_dir = physical.join(".agents/workflows");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&workflow_dir).unwrap();
        let role = agent_dir.join("reviewer.md");
        let workflow = workflow_dir.join("client-resource.yaml");
        let write_agent = |instructions| {
            std::fs::write(&role, format!("---\ndescription: Review\ncapabilities: []\n---\n{instructions}")).unwrap();
        };
        let write_workflow = |description| {
            std::fs::write(&workflow, format!(
                "description: {description}\nblock:\n  input: {{type: object, properties: {{}}, additionalProperties: false}}\n  edges: [{{from: workflow_start, to: done}}]\n  nodes:\n    workflow_start: {{type: start}}\n    done: {{type: return, outputs: []}}\n"
            )).unwrap();
        };
        write_agent("Client-only Agent");
        write_workflow("Client-only Workflow");
        let instructions = physical.join("AGENTS.md");
        std::fs::write(&instructions, "\u{feff}Client instructions").unwrap();
        let package = physical.join(".agents/skills/bound-skill");
        std::fs::create_dir_all(&package).unwrap();
        let skill_document = b"---\nname: bound-skill\ndescription: Client-only Skill\n---\nClient-only body\n";
        std::fs::write(package.join("SKILL.md"), skill_document).unwrap();
        let launcher = workspace_overlay_launcher(mount.path(), workspace);
        assert!(!workspace.exists());
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let retained = || {
            fixture.manager.sessions.configuration_bindings.lock().unwrap()[&fixture.sessions[0].id]
                .config.tool_deadline_policy.hard_deadline_seconds.unwrap().as_millis()
        };
        assert_eq!(retained(), 23_456);
        let runtime = fixture.manager.configuration_runtime(&fixture.sessions[0].id).unwrap();
        let assert_instructions = |expected: &str| {
            let resources = runtime.runtime_resources();
            let file = resources.project_context_files().iter()
                .find(|file| file.path == workspace.join("AGENTS.md")).unwrap();
            assert_eq!(file.content, expected);
        };
        assert_instructions("Client instructions");
        let reviewer = SubagentName::parse("reviewer").unwrap();
        let workflow_id = WorkflowId::parse("client-resource").unwrap();
        let assert_definitions = |agent_text: &str, workflow_description: &str| {
            let resources = runtime.runtime_resources();
            let agent = resources.subagents().get(&reviewer).unwrap();
            assert_eq!(agent.instructions(), agent_text);
            let workflows = resources.workflows();
            assert_eq!(workflows.enabled_exposures().keys().collect::<Vec<_>>(), [&workflow_id]);
            assert_eq!(workflows.get(&workflow_id).unwrap().description(), workflow_description);
        };
        assert_definitions("Client-only Agent", "Client-only Workflow");

        let source = SourceTarget::Workspace { directory: workspace.clone() };
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let request = |session_id| Method::SkillsList {
            target: source.clone(),
            execution_session: Some(session_id),
            offset: 0,
            limit: 32,
            expected_revision: None,
        };
        let MethodResult::Skills { page, authority } = call(&connection, 50, request(fixture.sessions[0].id.clone())).await else { panic!("live Workspace Skills"); };
        assert_eq!(authority, crate::app_server::protocol::WorkspaceCatalogAuthority::Client);
        let [descriptor] = page.data.as_slice() else { panic!("one Skill: {page:?}"); };
        assert_eq!(descriptor.catalog.name, "bound-skill");
        assert_eq!(descriptor.catalog.location, workspace.join(".agents/skills/bound-skill/SKILL.md").display().to_string());
        let operation_revision = descriptor.operation_revision.as_ref().expect("Client-owned Skill operation revision");
        let read = |offset, expected_revision| Method::SkillsRead {
            target: source.clone(),
            execution_session: Some(fixture.sessions[0].id.clone()),
            name: "bound-skill".into(),
            kind: crate::local_runtime::skill_management::SkillContentKind::Instructions,
            offset,
            max_bytes: 51,
            expected_revision,
        };
        let MethodResult::SkillContent { content: first } = call(&connection, 51, read(0, None)).await else { panic!("first bounded page"); };
        let MethodResult::SkillContent { content: rest } = call(
            &connection, 52, read(first.next_offset.unwrap(), Some(first.revision.clone())),
        ).await else { panic!("last bounded page"); };
        assert_eq!(first.skill.operation_revision.as_ref(), Some(operation_revision));
        assert_eq!(rest.skill.operation_revision.as_ref(), Some(operation_revision));
        assert_eq!(rest.revision, first.revision);
        assert!(rest.next_offset.is_none());
        let decoded: Vec<_> = [first.data_base64, rest.data_base64].into_iter()
            .flat_map(|page| base64::engine::general_purpose::STANDARD.decode(page).unwrap())
            .collect();
        assert_eq!(decoded, skill_document);
        {
            use crate::app_server::protocol::{JsonRpcVersion, Request, RequestId, Response};
            let response = connection.handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(53),
                call: request(unbound),
            }).await;
            let Response::Failure(failure) = response else { panic!("an unbound Session cannot list the first Session's Skills"); };
            assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));
        }
        let old = {
            let state = fixture.manager.applications.lock();
            state.view(fixture.sessions[0].id.as_ref()).and_then(|application| application.desired.input_revision)
        };
        write_config(34_567);
        write_agent("Reconciled Agent");
        write_workflow("Reconciled Workflow");
        std::fs::write(&instructions, "Reconciled instructions").unwrap();
        let observation = fixture.manager.reconcile_configuration(&source).await.unwrap();
        assert_eq!(observation.scope, source.application_scope());
        assert!(observation.desired.input_revision.is_some());
        let application = applied(&fixture, 0).await;
        assert_ne!(application.desired.input_revision, old);
        assert_eq!(application.units[&ApplyUnit::ExecutionPolicy], UnitApplication::Applied);
        assert_eq!(application.units[&ApplyUnit::Instructions], UnitApplication::Applied);
        assert_instructions("Reconciled instructions");
        assert_definitions("Reconciled Agent", "Reconciled Workflow");
        let effective = crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(&runtime).unwrap();
        assert_eq!(effective.tool_deadline.hard_deadline_seconds.unwrap().as_millis(), 34_567);

        std::fs::create_dir(workspace).unwrap();
        let decoy = workspace.join("rustx.toml");
        let decoy_text = "[agent.tools.native]\ntodo = 'direct'\nlegacy = 'do not repair'\n";
        std::fs::write(&decoy, decoy_text).unwrap();
        std::fs::write(&instructions, [0xff]).unwrap();
        fixture.manager.reconcile_configuration(&source).await.unwrap();
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), decoy_text);
        std::fs::remove_file(decoy).unwrap();
        std::fs::remove_dir(workspace).unwrap();
        let application = settled(&fixture, 0).await;
        assert!(matches!(&application.units[&ApplyUnit::Instructions],
            UnitApplication::Failed { diagnostic } if diagnostic.contains("instruction text is not UTF-8")
        ), "{application:?}");
        assert_instructions("Reconciled instructions");
        std::fs::write(&instructions, "Reconciled instructions").unwrap();

        std::fs::write(workspace, b"unrelated Server file").unwrap();
        write_config(45_678);
        fixture.manager.reconcile_configuration(&source).await.unwrap();
        let resolution = applied(&fixture, 0).await;
        assert_eq!(resolution.units[&ApplyUnit::ExecutionPolicy], UnitApplication::Applied);
        assert_eq!(retained(), 45_678);
        assert_eq!(std::fs::read(workspace).unwrap(), b"unrelated Server file");
        std::fs::remove_file(workspace).unwrap();

        let changed_during_capture = workflow.clone();
        let stable_workflow = std::fs::read(&workflow).unwrap();
        let hooks = fixture.manager.configuration.test_hooks.clone();
        fixture.manager.configuration.test_hooks.insert("before_bound_source_read", move || {
            hooks.insert("before_resource_verification", move || {
                std::fs::write(changed_during_capture, b"content changed after the definition read").unwrap();
            });
        });
        fixture.manager.reconcile_configuration(&source).await.unwrap();
        let application = settled(&fixture, 0).await;
        assert!(matches!(
            &application.units[&ApplyUnit::Capabilities],
            UnitApplication::Failed { diagnostic } if diagnostic.contains("resource definitions changed during capture")
        ), "{application:?}");
        assert_definitions("Reconciled Agent", "Reconciled Workflow");
        std::fs::write(&workflow, stable_workflow).unwrap();

        let admitted = runtime.runtime_resources();
        std::fs::write(&role, "invalid = [").unwrap();
        fixture.manager.reconcile_configuration(&source).await.unwrap();
        let application = applied(&fixture, 0).await;
        assert_eq!(application.units[&ApplyUnit::Capabilities], UnitApplication::Applied);
        {
            let state = fixture.manager.applications.lock();
            let (source, _) = state.latest_bound_source(fixture.sessions[0].id.as_str()).unwrap();
            assert!(source.subagents.get(&reviewer).is_none());
            let error = &source.subagents.invalid()[&reviewer];
            assert_eq!(error.source_file.as_ref(), Some(&workspace.join(".agents/agents/reviewer.md")));
            assert_eq!(error.field_path.as_deref(), Some("agents.reviewer"));
        }
        assert_eq!(admitted.subagents().get(&reviewer).unwrap().instructions(), "Reconciled Agent");
        let current = runtime.runtime_resources();
        assert!(current.subagents().get(&reviewer).is_none());
        assert_eq!(current.workflows().get(&workflow_id).unwrap().description(), "Reconciled Workflow");
        write_agent("Repaired Agent");
        fixture.manager.reconcile_configuration(&source).await.unwrap();
        assert_eq!(applied(&fixture, 0).await.units[&ApplyUnit::Capabilities], UnitApplication::Applied);
        assert_definitions("Repaired Agent", "Reconciled Workflow");
        assert!(!workspace.exists());
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn bound_reconcile_withdraws_unreadable_agents_without_falling_back_to_user_roles() {
    use crate::local_runtime::configuration::settings::{EffectiveConfiguration, SourceTarget};
    use rustx_events::runtime::subagent::SubagentName;
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let mount = tempfile::tempdir().unwrap();
        let physical = mount.path().join("physical");
        std::fs::rename(workspace, &physical).unwrap();
        let document = physical.join("rustx.toml");
        let write_policy = |millis| {
            let deadline = rustx_execution_protocol::Seconds::from_millis(millis);
            std::fs::write(
                &document,
                format!("[agent]\n[tool_deadline_policy]\nhard_deadline_seconds={deadline}\n"),
            )
            .unwrap();
        };
        write_policy(23_456);
        let user_agents = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .join("rustx/.agents/agents");
        let workspace_agents = physical.join(".agents/agents");
        let server_decoy = workspace.join(".agents/agents");
        let write_role = |root: &std::path::Path, label| {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(
                root.join("reviewer.md"),
                format!("---\ndescription: Review\ncapabilities: []\n---\n{label}"),
            )
            .unwrap();
        };
        write_role(&user_agents, "User reviewer");
        write_role(&workspace_agents, "Workspace reviewer");
        write_role(&server_decoy, "Server decoy reviewer");
        let launcher = workspace_overlay_launcher(mount.path(), workspace);
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        let reviewer = SubagentName::parse("reviewer").unwrap();
        let instructions = || {
            runtime
                .runtime_resources()
                .subagents()
                .get(&reviewer)
                .unwrap()
                .instructions()
                .to_owned()
        };
        assert_eq!(instructions(), "Workspace reviewer");

        let original_root = workspace.with_extension("retained");
        std::fs::rename(workspace, &original_root).unwrap();
        let target = SourceTarget::Workspace {
            directory: workspace.clone(),
        };
        for (deadline, replacement, label) in [
            (34_567, false, "Client reviewer with no Server Workspace"),
            (
                45_678,
                true,
                "Client reviewer with a replacement Server Workspace",
            ),
        ] {
            if replacement {
                std::fs::create_dir(workspace).unwrap();
            }
            write_role(&workspace_agents, label);
            write_policy(deadline);
            fixture
                .manager
                .reconcile_configuration(&target)
                .await
                .unwrap();
            let application = applied(&fixture, 0).await;
            assert_eq!(
                application.units[&ApplyUnit::ExecutionPolicy],
                UnitApplication::Applied
            );
            assert_eq!(
                application.units[&ApplyUnit::Capabilities],
                UnitApplication::Applied
            );
            assert_eq!(
                EffectiveConfiguration::adopted(&runtime)
                    .unwrap()
                    .tool_deadline
                    .hard_deadline_seconds
                    .unwrap()
                    .as_millis(),
                deadline
            );
            assert_eq!(instructions(), label);
        }

        std::fs::remove_dir(workspace).unwrap();
        std::fs::rename(original_root, workspace).unwrap();
        let invalid_collection = physical.join("unavailable-agents");
        std::fs::write(&invalid_collection, b"not a collection").unwrap();
        let exchange_collection = || {
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                &workspace_agents,
                rustix::fs::CWD,
                &invalid_collection,
                rustix::fs::RenameFlags::EXCHANGE,
            )
            .unwrap();
        };
        let admitted = runtime.runtime_resources();
        exchange_collection();
        write_policy(56_789);
        fixture
            .manager
            .reconcile_configuration(&target)
            .await
            .unwrap();
        let application = applied(&fixture, 0).await;
        assert_eq!(
            application.units[&ApplyUnit::ExecutionPolicy],
            UnitApplication::Applied
        );
        assert_eq!(
            application.units[&ApplyUnit::Capabilities],
            UnitApplication::Applied
        );
        let unavailable = runtime.runtime_resources();
        assert!(unavailable.subagents().get(&reviewer).is_none());
        {
            let state = fixture.manager.applications.lock();
            let (source, _) = state
                .latest_bound_source(fixture.sessions[0].id.as_str())
                .unwrap();
            assert!(
                source
                    .subagents
                    .discovery_diagnostics
                    .iter()
                    .any(|error| error.source_file.as_ref()
                        == Some(&workspace.join(".agents/agents"))
                        && error.inspection.category == Some("workspace_resources"))
            );
        }
        assert_eq!(
            EffectiveConfiguration::adopted(&runtime)
                .unwrap()
                .tool_deadline
                .hard_deadline_seconds
                .unwrap()
                .as_millis(),
            56_789
        );
        assert_eq!(
            admitted.subagents().get(&reviewer).unwrap().instructions(),
            "Client reviewer with a replacement Server Workspace"
        );

        exchange_collection();
        write_role(&workspace_agents, "Restored Workspace reviewer");
        fixture
            .manager
            .reconcile_configuration(&target)
            .await
            .unwrap();
        let application = applied(&fixture, 0).await;
        assert_eq!(
            application.units[&ApplyUnit::Capabilities],
            UnitApplication::Applied
        );
        assert_eq!(instructions(), "Restored Workspace reviewer");
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_inputs_commit_together_and_require_permission_for_a_replaced_workflow() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{ErrorData, Method, MethodResult};
    use crate::local_runtime::session_inputs::{
        SessionConfigContent, SessionInputChange, SessionInputReference, SessionInputReferences,
        SessionResources,
    };
    use rustx_events::runtime::subagent::SubagentName;
    use rustx_transcript::runtime::workflow::WorkflowId;
    use std::collections::BTreeMap;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let id = fixture.sessions[0].id.clone();
        let workspace = &fixture.workspaces[0];
        let review = WorkflowId::parse("review").unwrap();
        let helper = SubagentName::parse("reviewer").unwrap();
        let workflow_document = |description| format!(
            "description: {description}\nblock:\n  input: {{type: object, properties: {{}}, additionalProperties: false}}\n  edges: [{{from: workflow_start, to: done}}]\n  nodes:\n    workflow_start: {{type: start}}\n    done: {{type: return, outputs: []}}\n"
        );
        let workflows = workspace.join(".agents/workflows");
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(workflows.join("review.yaml"), workflow_document("Workspace review")).unwrap();
        std::fs::write(workspace.join("rustx.toml"), "").unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        let catalog = || runtime.runtime_resources();
        let ready = || catalog().workflows().enabled_exposures().contains_key(&review);
        let description = || catalog().workflows().get(&review).unwrap().description().to_owned();
        assert!(ready());
        assert_eq!(description(), "Workspace review");

        let (revision, _) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        let inputs = SessionResources {
            agents: BTreeMap::from([(helper.clone(), "---\ndescription: Review\ncapabilities: []\n---\nsession-only sentinel".into())]),
            workflows: BTreeMap::from([(review.clone(), workflow_document("Session review"))]),
            ..SessionResources::default()
        };
        let request = |expected_revision, session_config, session_resources| Method::SessionInputsWrite {
            resource_upload: None,
            plugin_edit: None,
            session_id: id.clone(),
            expected_revision,
            session_config,
            session_resources,
        };
        let MethodResult::SessionInputsWritten { revision: first } = call(
            &connection, 30, request(revision, None, Some(SessionInputChange::Replace(inputs.clone()))),
        ).await else { panic!("saved Session resources"); };
        assert_eq!(first, revision + 1);
        let _ = applied(&fixture, 0).await;
        assert_eq!(description(), "Session review");
        assert!(ready(), "explicit Session resources grant their own definition");

        let config = SessionConfigContent("[tool_deadline_policy]\nhard_deadline_seconds=23.456\n".into());
        let MethodResult::SessionInputsWritten { revision: second } = call(
            &connection, 31, request(first, Some(SessionInputChange::Replace(config.clone())), None),
        ).await else { panic!("saved Session config"); };
        assert_eq!(second, first + 1);
        let _ = applied(&fixture, 0).await;
        assert!(ready(), "the Session grant survives unrelated policy changes");
        assert_eq!(catalog().subagents().get(&helper).unwrap().instructions(), "session-only sentinel");
        let result = call(&connection, 32, Method::SettingsRead { session_id: id.clone() }).await;
        let MethodResult::Settings { projection } = &result else { panic!("Session settings"); };
        assert_eq!(projection.revision, second);
        let flags = projection.authored.as_ref().unwrap();
        assert!(flags.session_config && flags.session_resources);
        let encoded = serde_json::to_string(&result).unwrap();
        assert!(!encoded.contains("session-only sentinel"));
        assert!(!encoded.contains("23456"));

        let rejected = |request_id, call| {
            let connection = &connection;
            async move {
                use crate::app_server::protocol::{JsonRpcVersion, Request, RequestId, Response};
                let response = connection.handle_request(Request {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(request_id),
                    call,
                }).await;
                let Response::Failure(failure) = response else { panic!("rejected Session inputs"); };
                failure.error.data.unwrap()
            }
        };
        let stale = rejected(33, request(first, Some(SessionInputChange::Clear), None)).await;
        assert_eq!(stale, ErrorData::StaleSettings { expected: first, actual: second });
        let invalid = rejected(34, request(
            second, Some(SessionInputChange::Replace(SessionConfigContent("[app_server]\n".into()))),
            Some(SessionInputChange::Clear),
        )).await;
        assert_eq!(invalid, ErrorData::SessionInputInvalid);
        let (unchanged, settings) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        assert_eq!(unchanged, second);
        assert_eq!(settings.session_config, Some(config));
        assert_eq!(settings.session_resources, Some(inputs));

        let scoped = fixture.manager.configuration.source_bindings().clone();
        let catalog_on_disk = crate::local_runtime::session::SessionCatalog::open_existing(&scoped.runtime_root)
            .unwrap().unwrap();
        assert_eq!(catalog_on_disk.settings_revision(&id).unwrap(), second);
        assert_eq!(catalog_on_disk.lineage(&id, None).unwrap().1, settings);
        let source = SessionInputReference { session_id: id.clone(), revision: second };
        let MethodResult::SessionTransition { session: reused, .. } = call(
            &connection, 36, Method::SessionCreate {
                settings: crate::local_runtime::session::SessionPersistentState {
                    cwd: workspace.clone(), model: None, session_config: None, session_resources: None,
                },
                input_references: Some(SessionInputReferences {
                    resource_upload: None,
                    session_config: Some(source.clone()), session_resources: Some(source.clone()),
                }),
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
            },
        ).await else { panic!("created from exact saved Session inputs"); };
        let (reused_revision, snapshot) = fixture.manager.sessions.read_settings(&reused.id).await.unwrap();
        assert_eq!(snapshot.session_config, settings.session_config);
        assert_eq!(snapshot.session_resources, settings.session_resources);
        let MethodResult::SessionInputsWritten { revision: cleared } = call(
            &connection, 35, request(second, Some(SessionInputChange::Clear), Some(SessionInputChange::Clear)),
        ).await else { panic!("cleared both fields"); };
        assert_eq!(cleared, second + 1);
        let stale_ref = rejected(37, Method::SessionInputsWrite {
            resource_upload: None,
            plugin_edit: None,
            session_id: reused.id.clone(), expected_revision: reused_revision,
            session_config: Some(SessionInputChange::Reference(source)),
            session_resources: Some(SessionInputChange::Clear),
        }).await;
        assert_eq!(stale_ref, ErrorData::SessionInputSourceChanged);
        let (unchanged_revision, unchanged_snapshot) = fixture.manager.sessions.read_settings(&reused.id).await.unwrap();
        assert_eq!(unchanged_revision, reused_revision);
        assert_eq!(unchanged_snapshot, snapshot);
        let _ = applied(&fixture, 0).await;
        assert!(ready());
        assert_eq!(description(), "Workspace review");
        assert!(catalog().subagents().get(&helper).is_none());
        assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);

        let frozen = catalog();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        runtime.submit_inbound(input("request-A")).await.unwrap();
        fixture.gates[0].wait_entered().await;
        let admitted = runtime.configuration_cut().admitted_attempt.unwrap();
        let session_config = SessionConfigContent("[agent]\ndescription='Session'\n".into());
        let session_resources = SessionResources {
            workflows: BTreeMap::from([(review.clone(), workflow_document("Replacement review"))]),
            ..SessionResources::default()
        };
        let MethodResult::SessionInputsWritten { revision: joint } = call(
            &connection,
            38,
            request(
                cleared,
                Some(SessionInputChange::Replace(session_config.clone())),
                Some(SessionInputChange::Replace(session_resources.clone())),
            ),
        ).await else { panic!("saved the complete authorized candidate"); };
        assert_eq!(joint, cleared + 1);
        let (persisted_revision, persisted) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        assert_eq!(persisted_revision, joint);
        assert_eq!(persisted.session_config, Some(session_config));
        assert_eq!(persisted.session_resources, Some(session_resources));
        let staged = settled(&fixture, 0).await;
        assert_eq!(staged.units[&ApplyUnit::Capabilities], UnitApplication::Ready);
        assert_eq!(runtime.configuration_cut().admitted_attempt, Some(admitted));
        assert_eq!(catalog().revision(), frozen.revision());
        assert_eq!(description(), "Workspace review");

        fixture.gates[0].release();
        settlement.wait().await;
        assert_eq!(applied(&fixture, 0).await.units[&ApplyUnit::Capabilities], UnitApplication::Applied);
        assert!(ready());
        assert_eq!(description(), "Replacement review");
        runtime.submit_inbound(input("request-B")).await.unwrap();
        fixture.gates[1].wait_entered().await;
        fixture.gates[1].release();
        settlement.wait().await;
        let requests = fixture.provider.request_bodies();
        assert_eq!(requests.len(), 2);
        let current = catalog();
        for ((request, resources), expected) in requests.iter().zip([&frozen, &current]).zip(["Workspace review", "Replacement review"]) {
            let body: serde_json::Value = serde_json::from_str(request).unwrap();
            let tools = body["tools"].as_array().unwrap();
            assert!(tools.iter().any(|tool| tool["function"]["name"] == "codemode"));
            assert!(tools.iter().all(|tool| tool["function"]["name"] != "review"));
            let offered = resources.capability().script_definitions()
                .find(|tool| tool.name == "review").expect("scripted review");
            assert_eq!(offered.description, expected);
        }
        fixture.close().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_package_watch_refreshes_permissions_and_nested_source_from_the_same_binding() {
    use rustx_declarations::capabilities::source::ToolSourceId;
    use rustx_declarations::runtime::permission::resource::ResourcePermissionValue;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let root = fixture.workspaces[0].join(".agents/tools/watched");
        std::fs::create_dir_all(root.join("implementation/empty")).unwrap();
        std::fs::write(root.join("server.py"), "from implementation import tool\n").unwrap();
        let code = root.join("implementation/tool.py");
        std::fs::write(&code, "VERSION = 1\n").unwrap();
        std::fs::write(root.join("requirements.txt"), []).unwrap();
        let permission = root.join("permissions.toml");
        let write_permission = |value| {
            std::fs::write(
                &permission,
                format!("[permissions]\nplan='deny'\nautomatic='{value}'\nfull_access='allow'\n"),
            )
            .unwrap();
        };
        write_permission("ask");
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let source = ToolSourceId::ManagedPython("watched".into());
        let observe = |snapshot: &crate::runtime::resources::RuntimeResourceSnapshot| {
            let package = snapshot.managed_python_catalog().packages()[&source]
                .as_ref()
                .unwrap();
            (
                package.source_digest().to_owned(),
                package.permissions().unwrap().automatic,
            )
        };
        let (registered, observed) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watch = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_source_watch(stop).await }
        });
        observed.await.unwrap();
        let (original, automatic) = observe(&runtime.runtime_resources());
        assert_eq!(automatic, ResourcePermissionValue::Ask);
        let mut changes = fixture.manager.configuration_changes();
        write_permission("deny");
        while observe(&runtime.runtime_resources()).1 != ResourcePermissionValue::Deny {
            changes.changed().await.unwrap();
        }
        let frozen = runtime.runtime_resources();
        assert_eq!(
            observe(&frozen),
            (original.clone(), ResourcePermissionValue::Deny)
        );

        let mut settlement = super::SettlementReceiptWait::capture(&runtime);
        runtime.submit_inbound(input("request-A")).await.unwrap();
        fixture.gates[0].wait_entered().await;
        let running = runtime
            .configuration_cut()
            .admitted_attempt
            .expect("the first request is admitted");
        let (resynced, recaptured) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                resynced.send(()).unwrap();
            },
        );
        std::fs::write(&code, "VERSION = 2\n").unwrap();
        recaptured.await.unwrap();
        let staged = settled(&fixture, 0).await;
        assert_eq!(
            staged.units[&ApplyUnit::Capabilities],
            UnitApplication::Ready
        );
        assert_eq!(
            runtime.configuration_cut().admitted_attempt,
            Some(running.clone())
        );
        assert_eq!(observe(&runtime.runtime_resources()), observe(&frozen));
        fixture.gates[0].release();
        settlement.wait().await;
        applied(&fixture, 0).await;
        let next = observe(&runtime.runtime_resources());
        assert_ne!(next.0, original);
        assert_eq!(next.1, ResourcePermissionValue::Deny);
        assert_eq!(observe(&frozen), (original, ResourcePermissionValue::Deny));

        runtime.submit_inbound(input("request-B")).await.unwrap();
        fixture.gates[1].wait_entered().await;
        assert_ne!(runtime.configuration_cut().admitted_attempt, Some(running));
        assert_eq!(observe(&runtime.runtime_resources()), next);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(fixture.provider.request_bodies().len(), 2);
        stop.cancel();
        watch.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
#[allow(clippy::too_many_lines)]
async fn client_source_watch_reloads_guidance_and_skill_metadata_after_registration() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let mount = tempfile::tempdir().unwrap();
        let physical = mount.path().join("physical");
        std::fs::rename(workspace, &physical).unwrap();
        let instructions = physical.join("AGENTS.md");
        std::fs::write(&instructions, "before watch").unwrap();
        let collection = physical.join(".agents/skills");
        std::fs::create_dir_all(&collection).unwrap();
        let original_package = physical.join("skills-a");
        std::fs::create_dir(&original_package).unwrap();
        let replacement_package = physical.join("skills-b");
        std::fs::create_dir(&replacement_package).unwrap();
        let aliases = physical.join("aliases");
        std::fs::create_dir(&aliases).unwrap();
        let targets = physical.join("targets");
        std::fs::create_dir(&targets).unwrap();
        let selected = aliases.join("selected");
        std::os::unix::fs::symlink("../skills-a", &selected).unwrap();
        std::os::unix::fs::symlink("../../aliases/selected", collection.join("watched")).unwrap();
        let select = |target| {
            let next = aliases.join(".new");
            std::os::unix::fs::symlink(target, &next).unwrap();
            std::fs::rename(next, &selected).unwrap();
        };
        let rules = physical.join("rules");
        std::fs::create_dir(&rules).unwrap();
        let ignore = rules.join("skill-ignore");
        std::fs::write(&ignore, []).unwrap();
        std::os::unix::fs::symlink("../../rules/skill-ignore", collection.join(".gitignore"))
            .unwrap();
        let marker = original_package.join("SKILL.md");
        let write_marker = |marker: &std::path::Path, description| {
            std::fs::write(
                marker,
                format!(
                    "---\nname: watched\ndescription: {description}\n---\nBody remains on demand\n"
                ),
            )
            .unwrap();
        };
        write_marker(&marker, "Before watch");
        write_marker(
            &replacement_package.join("SKILL.md"),
            "Intermediate retarget",
        );
        let launcher = workspace_overlay_launcher(mount.path(), workspace);
        assert!(!workspace.exists());
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = fixture.sessions[0].id.clone();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        assert_eq!(
            runtime.runtime_resources().capability().skills().packages()[0].description(),
            "Before watch"
        );
        let (registered, observed) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let manager = fixture.manager.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let worker_stop = stop.clone();
        let watcher = tokio::spawn(async move { manager.run_source_watch(worker_stop).await });
        observed.await.unwrap();
        let mut changed = fixture.manager.configuration_changes();
        std::fs::write(&instructions, "after watch").unwrap();
        write_marker(&marker, "After watch");
        loop {
            let resources = runtime.runtime_resources();
            if resources
                .capability()
                .skills()
                .packages()
                .iter()
                .any(|skill| skill.description() == "After watch")
                && resources
                    .project_context_files()
                    .iter()
                    .any(|file| file.content == "after watch")
            {
                break;
            }
            changed.changed().await.unwrap();
        }
        select("../skills-b");
        while runtime.runtime_resources().capability().skills().packages()[0].description()
            != "Intermediate retarget"
        {
            changed.changed().await.unwrap();
        }
        std::fs::write(&ignore, "watched\n").unwrap();
        while !runtime
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .is_empty()
        {
            changed.changed().await.unwrap();
        }
        std::fs::write(&ignore, []).unwrap();
        while runtime
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .is_empty()
        {
            changed.changed().await.unwrap();
        }
        assert_eq!(
            runtime.runtime_resources().capability().skills().packages()[0].description(),
            "Intermediate retarget"
        );

        select("../targets/pending");
        while !runtime
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .is_empty()
        {
            changed.changed().await.unwrap();
        }
        let restored = targets.join("pending");
        let staged = mount.path().join("staging");
        std::fs::create_dir(&staged).unwrap();
        write_marker(&staged.join("SKILL.md"), "Missing target recovered");
        std::fs::rename(staged, restored).unwrap();
        while runtime
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .first()
            .is_none_or(|skill| skill.description() != "Missing target recovered")
        {
            changed.changed().await.unwrap();
        }

        let endpoint = fixture.manager.execution_endpoint(&id).unwrap();
        let admission = endpoint.admission().unwrap().clone();
        let retired_lane = endpoint.control().unwrap();
        let (captured, stale_result) = tokio::sync::oneshot::channel();
        let (release, parked) = std::sync::mpsc::channel();
        fixture
            .manager
            .configuration
            .test_hooks
            .insert("bound_watch_captured", move || {
                captured.send(()).unwrap();
                let _ = parked.recv();
            });
        std::fs::write(&instructions, "stale before detach").unwrap();
        stale_result.await.unwrap();
        endpoint.detach_live_pair_for_test();
        assert!(endpoint.control().is_none());

        let (resynced, rebound) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                resynced.send(()).unwrap();
            },
        );
        std::fs::write(&instructions, "current after detach").unwrap();
        write_marker(&marker, "Current after detach");
        select("../skills-a");
        Fixture::admit_execution_pair(&endpoint).await;
        assert!(endpoint.control().is_none());
        let reopened = fixture.reopen_session_context(&id).await;
        assert_ne!(reopened.admission(), Some(&admission));
        assert!(!reopened.control().unwrap().same_pair(&retired_lane));
        rebound.await.unwrap();
        loop {
            let resources = runtime.runtime_resources();
            if resources.capability().skills().packages()[0].description() == "Current after detach"
                && resources
                    .project_context_files()
                    .iter()
                    .any(|file| file.content == "current after detach")
            {
                break;
            }
            changed.changed().await.unwrap();
        }
        let (completed, old_finished) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                completed.send(()).unwrap();
            },
        );
        release.send(()).unwrap();
        old_finished.await.unwrap();
        let _ = settled(&fixture, 0).await;
        let resources = runtime.runtime_resources();
        assert_eq!(
            resources.capability().skills().packages()[0].description(),
            "Current after detach"
        );
        assert_eq!(
            resources
                .project_context_files()
                .iter()
                .map(|file| file.content.as_str())
                .collect::<Vec<_>>(),
            ["current after detach"]
        );
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        assert!(!workspace.exists());
        stop.cancel();
        watcher.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn bound_skill_watch_keeps_the_failed_target_observable() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let mount = tempfile::tempdir().unwrap();
        let physical = mount.path().join("physical");
        std::fs::rename(workspace, &physical).unwrap();
        std::fs::write(physical.join("rustx.toml"), "").unwrap();
        let collection = physical.join(".agents/skills");
        std::fs::create_dir_all(&collection).unwrap();
        let original = physical.join("targets/a");
        let replacement = physical.join("targets/b");
        std::fs::create_dir_all(&original).unwrap();
        std::fs::create_dir_all(&replacement).unwrap();
        let write_marker = |directory: &std::path::Path, description| {
            std::fs::write(
                directory.join("SKILL.md"),
                format!("---\nname: foo\ndescription: {description}\n---\nBody\n"),
            )
            .unwrap();
        };
        write_marker(&original, "Original");
        std::fs::write(replacement.join("SKILL.md"), "broken frontmatter").unwrap();
        std::os::unix::fs::symlink("../../targets/a", collection.join("foo")).unwrap();
        let launcher = workspace_overlay_launcher(mount.path(), workspace);
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        let lane = endpoint.control().unwrap();
        let description = |snapshot: &crate::runtime::resources::RuntimeResourceSnapshot| {
            snapshot.capability().skills().packages()[0]
                .description()
                .to_owned()
        };

        let wait_for_resync = || {
            let (send, receive) = tokio::sync::oneshot::channel();
            fixture.manager.configuration.test_hooks.insert(
                "bound_configuration_watch_resynced",
                move || {
                    send.send(()).unwrap();
                },
            );
            receive
        };
        let registered = wait_for_resync();
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_source_watch(stop).await }
        });
        registered.await.unwrap();

        let mut settlement = super::SettlementReceiptWait::capture(&runtime);
        runtime
            .submit_inbound(input("keep-original"))
            .await
            .unwrap();
        fixture.gates[0].wait_entered().await;
        let frozen = runtime.runtime_resources();
        assert_eq!(description(&frozen), "Original");

        let (captured, retargeted) = tokio::sync::oneshot::channel();
        let (resume, parked) = std::sync::mpsc::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                captured.send(()).unwrap();
                let _ = parked.recv();
            },
        );
        let next = physical.join(".next");
        std::os::unix::fs::symlink("../../targets/b", &next).unwrap();
        std::fs::rename(next, collection.join("foo")).unwrap();
        retargeted.await.unwrap();
        let invalid = settled(&fixture, 0).await;
        assert_eq!(
            invalid.units[&ApplyUnit::Capabilities],
            UnitApplication::Ready
        );
        {
            let state = fixture.manager.applications.lock();
            let (source, _) = state.latest_bound_source(id.as_str()).unwrap();
            assert_eq!(source.skills.packages(), []);
            assert!(matches!(source.invalid_skills.as_ref(), [skill] if skill.name == "foo"));
            assert!(
                source
                    .skills
                    .diagnostics()
                    .iter()
                    .any(|diagnostic| matches!(
                        diagnostic,
                        crate::skills::SkillDiagnostic::PackageInvalid {
                            source: rustx_packages::skills::source::SkillSource::Workspace,
                            ..
                        }
                    ))
            );
            let observed = state
                .bound_source_reads(id.as_str(), &lane)
                .unwrap()
                .skills
                .as_ref()
                .unwrap();
            assert!(observed.complete);
            assert!(observed.paths.contains_key(&workspace.join("targets/b")));
            assert!(!observed.paths.contains_key(&workspace.join("targets/a")));
        }
        assert_eq!(description(&runtime.runtime_resources()), "Original");

        let registered = wait_for_resync();
        resume.send(()).unwrap();
        registered.await.unwrap();
        let resynced = settled(&fixture, 0).await;
        assert_eq!(
            resynced.desired.input_revision,
            invalid.desired.input_revision
        );
        assert_eq!(resynced.units, invalid.units);
        let recovered = wait_for_resync();
        write_marker(&replacement, "Recovered");
        recovered.await.unwrap();
        let prepared = settled(&fixture, 0).await;
        assert_ne!(prepared.desired, resynced.desired);
        assert_eq!(
            prepared.units[&ApplyUnit::Capabilities],
            UnitApplication::Ready
        );
        assert_eq!(description(&runtime.runtime_resources()), "Original");
        assert_eq!(description(&frozen), "Original");
        assert!(endpoint.control().unwrap().same_pair(&lane));

        fixture.gates[0].release();
        settlement.wait().await;
        assert_eq!(
            applied(&fixture, 0).await.units[&ApplyUnit::Capabilities],
            UnitApplication::Applied
        );
        assert_eq!(description(&runtime.runtime_resources()), "Recovered");
        assert_eq!(description(&frozen), "Original");
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        assert!(!workspace.exists());
        stop.cancel();
        watcher.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
async fn isolate_bound_skill_workspace(
    fixture: &Fixture,
) -> (tempfile::TempDir, std::path::PathBuf, tokio::process::Child) {
    let mount = tempfile::tempdir().unwrap();
    let physical = mount.path().join("physical");
    std::fs::rename(&fixture.workspaces[0], &physical).unwrap();
    std::fs::write(physical.join("rustx.toml"), "").unwrap();
    let collection = physical.join(".agents/skills");
    std::fs::create_dir_all(&collection).unwrap();
    for target in ["a", "b"] {
        let package = physical.join("targets").join(target);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: foo\ndescription: Skill {target}\n---\nBody\n"),
        )
        .unwrap();
    }
    std::os::unix::fs::symlink("../../targets/a", collection.join("foo")).unwrap();
    let launcher = workspace_overlay_launcher(mount.path(), &fixture.workspaces[0]);
    let child = fixture.start_execution_via(0, Some(&launcher)).await;
    fixture.load(0).await.unwrap().unwrap();
    (mount, physical, child)
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn session_input_commit_publishes_its_bound_skill_dependencies() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};

    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (_mount, physical, mut client) = isolate_bound_skill_workspace(&fixture).await;
        let id = &fixture.sessions[0].id;
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        let lane = endpoint.control().unwrap();
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let description = || {
            runtime.runtime_resources().capability().skills().packages()[0]
                .description()
                .to_owned()
        };
        let hooks = &fixture.manager.configuration.test_hooks;
        let next_resync = || {
            let (tx, rx) = tokio::sync::oneshot::channel();
            hooks.insert("bound_configuration_watch_resynced", move || {
                tx.send(()).unwrap();
            });
            rx
        };
        let registered = next_resync();
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_source_watch(stop).await }
        });
        registered.await.unwrap();
        let check_paths = |expected, previous| {
            let state = fixture.manager.applications.lock();
            let paths = &state
                .bound_source_reads(id.as_str(), &lane)
                .unwrap()
                .skills
                .as_ref()
                .unwrap()
                .paths;
            assert!(paths.contains_key(&fixture.workspaces[0].join(expected)));
            assert!(!paths.contains_key(&fixture.workspaces[0].join(previous)));
        };
        assert_eq!(description(), "Skill a");
        check_paths("targets/a", "targets/b");

        let (captured, parked) = tokio::sync::oneshot::channel();
        let (resume, released) = std::sync::mpsc::channel();
        hooks.insert("bound_watch_captured", move || {
            captured.send(()).unwrap();
            let _ = released.recv();
        });
        let staged = physical.join(".next");
        std::os::unix::fs::symlink("../../targets/b", &staged).unwrap();
        std::fs::rename(staged, physical.join(".agents/skills/foo")).unwrap();
        parked.await.unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let (revision, _) = fixture.manager.sessions.read_settings(id).await.unwrap();
        let session_config =
            SessionConfigContent("[tool_deadline_policy]\nhard_deadline_seconds=12.345\n".into());
        let MethodResult::SessionInputsWritten { revision: written } = call(
            &connection,
            1,
            Method::SessionInputsWrite {
                resource_upload: None,
                plugin_edit: None,
                session_id: id.clone(),
                expected_revision: revision,
                session_config: Some(SessionInputChange::Replace(session_config.clone())),
                session_resources: None,
            },
        )
        .await
        else {
            panic!("Session setting commit");
        };
        assert_eq!(written, revision + 1);
        let committed = applied(&fixture, 0).await.desired;
        assert_eq!(description(), "Skill b");
        check_paths("targets/b", "targets/a");

        let old = next_resync();
        resume.send(()).unwrap();
        old.await.unwrap();
        assert_eq!(
            fixture
                .manager
                .configuration_application(id)
                .unwrap()
                .desired,
            committed
        );
        let new_watch = next_resync();
        new_watch.await.unwrap();
        let updated = next_resync();
        std::fs::write(
            physical.join("targets/b/SKILL.md"),
            "---\nname: foo\ndescription: Updated b\n---\nBody\n",
        )
        .unwrap();
        updated.await.unwrap();
        assert_eq!(
            applied(&fixture, 0).await.units[&ApplyUnit::Capabilities],
            UnitApplication::Applied
        );
        assert_eq!(description(), "Updated b");
        let (persisted_revision, persisted) =
            fixture.manager.sessions.read_settings(id).await.unwrap();
        assert_eq!(persisted_revision, written);
        assert_eq!(persisted.session_config, Some(session_config));
        assert!(endpoint.control().unwrap().same_pair(&lane));
        assert!(!fixture.workspaces[0].exists());
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        stop.cancel();
        watcher.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_session_settings_settle_across_catalog_faults_and_drain() {
    use crate::app_server::{
        connection::AppServerConnection,
        host::ServerLifecycle,
        protocol::{ErrorData, JsonRpcVersion, Method, Request, RequestId, Response},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};
    use crate::runtime::driver::Gate;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        let lane = endpoint.control().unwrap();
        let (revision, original) = fixture.manager.sessions.read_settings(id).await.unwrap();
        let connection = Arc::new(AppServerConnection::new(fixture.host.clone()));
        super::super::protocol::initialize(&connection).await;
        let content =
            SessionConfigContent("[tool_deadline_policy]\nhard_deadline_seconds=12.345\n".into());
        let request = |wire_id| Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(wire_id),
            call: Method::SessionInputsWrite {
                resource_upload: None,
                plugin_edit: None,
                session_id: id.clone(),
                expected_revision: revision,
                session_config: Some(SessionInputChange::Replace(content.clone())),
                session_resources: None,
            },
        };
        let observe = || fixture.manager.applications.lock().bound_source_cut(id);

        let before = observe();
        fixture
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .arm_write_fault_before_rename();
        let Response::Failure(failure) = connection.handle_request(request(1)).await else {
            panic!("pre-rename catalog failure");
        };
        assert_eq!(failure.error.data, Some(ErrorData::OperationFailed));
        assert_eq!(
            fixture.manager.sessions.read_settings(id).await.unwrap(),
            (revision, original.clone())
        );
        assert_eq!(observe(), before);

        let captured = Arc::new(Gate::default());
        let _released = captured.arm_scoped();
        fixture
            .manager
            .configuration
            .test_hooks
            .insert("before_capture_verification", {
                let captured = captured.clone();
                move || captured.enter()
            });
        let stale = tokio::spawn({
            let connection = connection.clone();
            let request = request(2);
            async move { connection.handle_request(request).await }
        });
        captured.wait_entered_async().await;
        endpoint.detach_live_pair_for_test();
        assert!(endpoint.control().is_none());
        Fixture::admit_execution_pair(&endpoint).await;
        assert!(endpoint.control().is_none());
        captured.release();
        let Response::Failure(failure) = stale.await.unwrap() else {
            panic!("lost pair accepted");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));
        assert_eq!(
            fixture.manager.sessions.read_settings(id).await.unwrap(),
            (revision, original)
        );
        assert_eq!(observe(), before);
        let reopened = fixture.reopen_session_context(id).await;
        assert!(!reopened.control().unwrap().same_pair(&lane));

        let disk = Arc::new(Gate::default());
        let _release = disk.arm_scoped();
        {
            let mut catalog = fixture.manager.sessions.catalog.lock().await;
            catalog.gate_catalog_file_sync(disk.clone());
            catalog.arm_write_fault_after_rename();
        }
        let committing = tokio::spawn({
            let connection = connection.clone();
            let request = request(3);
            async move { connection.handle_request(request).await }
        });
        disk.wait_entered_async().await;
        tokio::task::spawn_blocking({
            let host = fixture.host.clone();
            move || host.begin_drain()
        })
        .await
        .unwrap();
        assert_eq!(
            fixture.host.diagnostics().lifecycle,
            ServerLifecycle::Draining
        );
        assert!(!committing.is_finished(), "catalog sync is still parked");
        disk.release();

        let Response::Failure(failure) = committing.await.unwrap() else {
            panic!("post-rename durability fault");
        };
        assert_eq!(
            failure.error.data,
            Some(ErrorData::CommittedDurabilityUncertain)
        );
        let (visible_revision, saved) = fixture.manager.sessions.read_settings(id).await.unwrap();
        assert_eq!(visible_revision, revision + 1);
        assert_eq!(saved.session_config, Some(content));
        let from_disk = crate::local_runtime::session::SessionCatalog::open_existing(
            &fixture.manager.configuration.source_bindings().runtime_root,
        )
        .unwrap()
        .unwrap();
        assert_eq!(from_disk.settings_revision(id).unwrap(), visible_revision);
        assert_eq!(from_disk.lineage(id, None).unwrap().1, saved);
        assert_ne!(observe().0, before.0);
        assert_eq!(observe().1, None);
        assert!(
            fixture
                .manager
                .applications
                .lock()
                .bound_source_failed(id.as_str())
        );
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn newer_bound_skill_observation_fences_an_older_session_input() {
    bound_skill_capture_fences_older_settings(true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn in_flight_bound_skill_capture_fences_older_settings() {
    bound_skill_capture_fences_older_settings(false).await;
}

#[cfg(target_os = "linux")]
async fn bound_skill_capture_fences_older_settings(already_published: bool) {
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{ErrorData, JsonRpcVersion, Method, Request, RequestId, Response},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};
    use crate::runtime::driver::Gate;

    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (_mount, physical, mut client) = isolate_bound_skill_workspace(&fixture).await;
        let id = &fixture.sessions[0].id;
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        let lane = endpoint.control().unwrap();
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let description = || {
            runtime.runtime_resources().capability().skills().packages()[0]
                .description()
                .to_owned()
        };
        let hooks = &fixture.manager.configuration.test_hooks;
        let next_resync = || {
            let (tx, rx) = tokio::sync::oneshot::channel();
            hooks.insert("bound_configuration_watch_resynced", move || {
                tx.send(()).unwrap();
            });
            rx
        };
        let registered = next_resync();
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_source_watch(stop).await }
        });
        registered.await.unwrap();

        let gate = Arc::new(Gate::default());
        let _release = gate.arm_scoped();
        let after_retarget = Arc::new(Gate::default());
        let _unpark_watch = after_retarget.arm_scoped();
        hooks.insert("before_capture_verification", {
            let gate = gate.clone();
            move || gate.enter()
        });
        let connection = AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        let (revision, original) = fixture.manager.sessions.read_settings(id).await.unwrap();
        let session = id.clone();
        let write = tokio::spawn(async move {
            connection
                .handle_request(Request {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(1),
                    call: Method::SessionInputsWrite {
                        resource_upload: None,
                        plugin_edit: None,
                        session_id: session,
                        expected_revision: revision,
                        session_config: Some(SessionInputChange::Replace(SessionConfigContent(
                            "[tool_deadline_policy]\nhard_deadline_seconds=12.345\n".into(),
                        ))),
                        session_resources: None,
                    },
                })
                .await
        });
        gate.wait_entered_async().await;
        assert_eq!(description(), "Skill a");

        let before_retarget = applied(&fixture, 0).await.desired;
        let watch_gate = if already_published {
            "bound_configuration_watch_resynced"
        } else {
            "bound_watch_captured"
        };
        hooks.insert(watch_gate, {
            let after_retarget = after_retarget.clone();
            move || after_retarget.enter()
        });
        let staged = physical.join(".next");
        std::os::unix::fs::symlink("../../targets/b", &staged).unwrap();
        std::fs::rename(staged, physical.join(".agents/skills/foo")).unwrap();
        after_retarget.wait_entered_async().await;
        let at_cut = applied(&fixture, 0).await.desired;
        if already_published {
            assert_ne!(at_cut, before_retarget);
            assert_eq!(description(), "Skill b");
        } else {
            assert_eq!(
                at_cut, before_retarget,
                "the watch has read B without publishing it"
            );
            assert_eq!(description(), "Skill a");
        }
        gate.release();
        let Response::Failure(failure) = write.await.unwrap() else {
            panic!("old capture overwrote the new observation");
        };
        assert_eq!(
            failure.error.data,
            Some(ErrorData::SessionInputSourceChanged)
        );
        assert_eq!(
            fixture.manager.sessions.read_settings(id).await.unwrap(),
            (revision, original)
        );
        assert_eq!(
            fixture
                .manager
                .configuration_application(id)
                .unwrap()
                .desired,
            at_cut
        );
        let after_publish = Arc::new(Gate::default());
        let _unpark_publish = after_publish.arm_scoped();
        let published = if already_published {
            after_retarget
        } else {
            let published = after_publish;
            hooks.insert("bound_configuration_watch_resynced", {
                let published = published.clone();
                move || published.enter()
            });
            after_retarget.release();
            published.wait_entered_async().await;
            published
        };
        let adopted = applied(&fixture, 0).await.desired;
        assert_ne!(adopted, before_retarget);
        assert_eq!(description(), "Skill b");
        {
            let application = fixture.manager.applications.lock();
            let paths = &application
                .bound_source_reads(id.as_str(), &lane)
                .unwrap()
                .skills
                .as_ref()
                .unwrap()
                .paths;
            assert!(paths.contains_key(&fixture.workspaces[0].join("targets/b")));
            assert!(!paths.contains_key(&fixture.workspaces[0].join("targets/a")));
        }
        let new_watch = next_resync();
        published.release();
        new_watch.await.unwrap();
        let updated = next_resync();
        std::fs::write(
            physical.join("targets/b/SKILL.md"),
            "---\nname: foo\ndescription: Updated b\n---\nBody\n",
        )
        .unwrap();
        updated.await.unwrap();
        assert_ne!(applied(&fixture, 0).await.desired, adopted);
        assert_eq!(description(), "Updated b");
        assert!(endpoint.control().unwrap().same_pair(&lane));
        assert!(!fixture.workspaces[0].exists());
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        stop.cancel();
        watcher.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn a_bound_source_rechecks_after_its_final_document_read_fails() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (mount, physical, mut client) = isolate_bound_skill_workspace(&fixture).await;
        let id = &fixture.sessions[0].id;
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        let lane = endpoint.control().unwrap();
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let hooks = &fixture.manager.configuration.test_hooks;
        let (registered, ready) = tokio::sync::oneshot::channel();
        hooks.insert("bound_configuration_watch_resynced", move || { registered.send(()).unwrap(); });
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_source_watch(stop).await }
        });
        ready.await.unwrap();
        let (failed_capture, failed) = tokio::sync::oneshot::channel();
        let (resume, parked) = std::sync::mpsc::channel();
        hooks.insert("bound_configuration_watch_resynced", move || {
            failed_capture.send(()).unwrap();
            let _ = parked.recv();
        });
        hooks.fail_once("bound_workspace_verification_unavailable");
        let staged = mount.path().join("AGENTS.md");
        std::fs::write(&staged, "Edited before a failed verification").unwrap();
        std::fs::rename(staged, physical.join("AGENTS.md")).unwrap();
        failed.await.unwrap();
        let failure = settled(&fixture, 0).await;
        assert!(matches!(&failure.units[&ApplyUnit::Instructions], UnitApplication::Failed { diagnostic } if diagnostic.contains("physical operation unavailable")));
        {
            let application = fixture.manager.applications.lock();
            assert!(application.bound_source_failed(id.as_str()));
            assert!(application.bound_source_reads(id.as_str(), &lane).unwrap().skills.as_ref().unwrap().complete);
        }
        assert!(runtime.runtime_resources().project_context_files().iter().all(|file| file.content != "Edited before a failed verification"));
        let (retrying, retry) = tokio::sync::oneshot::channel();
        let (read, continue_reading) = std::sync::mpsc::channel();
        hooks.insert("bound_source_recovery_due", move || {
            retrying.send(()).unwrap();
            let _ = continue_reading.recv();
        });
        tokio::time::pause();
        resume.send(()).unwrap();
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        retry.await.unwrap();
        tokio::time::resume();
        read.send(()).unwrap();
        let mut changed = fixture.manager.configuration_changes();
        loop {
            if let Some(view) = fixture.manager.configuration_application(id)
                && view.desired != failure.desired
                && view.units[&ApplyUnit::Instructions] == UnitApplication::Applied
            {
                break;
            }
            changed.changed().await.unwrap();
        }
        assert!(runtime.runtime_resources().project_context_files().iter().any(|file| file.content == "Edited before a failed verification"));
        assert!(endpoint.control().unwrap().same_pair(&lane));
        assert!(!fixture.workspaces[0].exists());
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        stop.cancel();
        watcher.await.unwrap().unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    })).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replacing_a_skill_directory_atomically_refreshes_the_catalog() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        let skills = workspace.join(".agents/skills");
        std::fs::create_dir_all(&skills).unwrap();
        let target = workspace.join("physical-skill");
        let replacement = workspace.join("replacement-skill");
        for (folder, description) in [(&target, "Original"), (&replacement, "Replacement")] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: watched\ndescription: {description}\n---\nBody\n"),
            )
            .unwrap();
        }
        std::os::unix::fs::symlink("../../physical-skill", skills.join("watched")).unwrap();

        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let description = || {
            runtime.runtime_resources().capability().skills().packages()[0]
                .description()
                .to_owned()
        };
        assert_eq!(description(), "Original");

        let (registered, ready) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        ready.await.unwrap();

        let mut changes = fixture.manager.configuration_changes();
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            &target,
            rustix::fs::CWD,
            &replacement,
            rustix::fs::RenameFlags::EXCHANGE,
        )
        .unwrap();
        while description() != "Replacement" {
            changes.changed().await.unwrap();
        }

        std::fs::write(
            target.join("SKILL.md"),
            "---\nname: watched\ndescription: Updated after swap\n---\nBody\n",
        )
        .unwrap();
        while description() != "Updated after swap" {
            changes.changed().await.unwrap();
        }

        let endpoint = fixture.manager.execution_endpoint(id).unwrap();
        endpoint.control().unwrap().health().unwrap();
        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[cfg(all(target_os = "linux", feature = "mcp-fixture"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn bound_workspace_mcp_catalog_uses_client_definitions_and_rejects_server_loopback() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::{configuration::settings::SourceTarget, mcp_probe::McpProbeOutcome};
    use crate::tools::mcp::{
        catalog::CatalogKind,
        fixture::streamable_http::{HttpFixture, HttpFixtureControl},
    };
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let physical = tempfile::tempdir().unwrap();
        let overlay = physical.path().join("physical");
        std::fs::rename(workspace, &overlay).unwrap();
        let control = HttpFixtureControl::default();
        let service = HttpFixture::start(control.clone()).await;
        let document = format!("[mcp_servers.inventory]\nurl = {:?}\n", service.endpoint);
        let resources = overlay.join(".agents");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(resources.join("mcp.toml"), &document).unwrap();
        let launcher = workspace_overlay_launcher(physical.path(), workspace);
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let MethodResult::McpSource {
            authority,
            source: Some(source),
            ..
        } = call(
            &connection,
            98,
            Method::McpSourceRead {
                cursor: None,
                target: SourceTarget::Workspace {
                    directory: workspace.clone(),
                },
                execution_session: fixture.sessions[0].id.clone(),
            },
        )
        .await
        else {
            panic!("bound Workspace MCP source");
        };
        assert_eq!(
            authority,
            crate::app_server::protocol::WorkspaceCatalogAuthority::Client
        );
        assert_eq!(
            source.revision,
            crate::local_runtime::settings::revision(Some(document.as_bytes()))
        );
        assert_eq!(source.path, workspace.join(".agents/mcp.toml"));
        assert_eq!(
            source
                .authored
                .unwrap()
                .into_keys()
                .map(|id| id.to_string())
                .collect::<Vec<_>>(),
            ["inventory"],
        );
        let revision = source.revision;
        assert!(!workspace.exists());
        std::fs::create_dir_all(workspace.join(".agents")).unwrap();
        let decoy = b"[mcp_servers.decoy]\nurl='http://127.0.0.1:1'\n";
        std::fs::write(workspace.join(".agents/mcp.toml"), decoy).unwrap();
        assert_ne!(
            revision,
            crate::local_runtime::settings::revision(Some(decoy))
        );
        let MethodResult::McpSource {
            authority,
            source: Some(source),
            ..
        } = call(
            &connection,
            100,
            Method::McpSourceRead {
                cursor: None,
                target: SourceTarget::Workspace {
                    directory: workspace.clone(),
                },
                execution_session: fixture.sessions[0].id.clone(),
            },
        )
        .await
        else {
            panic!("Client source with a Server decoy");
        };
        assert_eq!(
            authority,
            crate::app_server::protocol::WorkspaceCatalogAuthority::Client
        );
        assert_eq!(source.revision, revision);
        assert!(
            source
                .authored
                .unwrap()
                .keys()
                .all(|id| id.as_str() != "decoy")
        );
        let MethodResult::McpProbe { result: probe } = call(
            &connection,
            101,
            Method::McpProbe {
                target: SourceTarget::Workspace {
                    directory: workspace.clone(),
                },
                execution_session: Some(fixture.sessions[0].id.clone()),
                id: crate::runtime::identity::McpServerId::new("inventory"),
                expected_revision: revision.clone(),
            },
        )
        .await
        else {
            panic!("Client revision probe");
        };
        assert_eq!(probe.outcome, McpProbeOutcome::ConnectionFailed);
        assert_eq!(probe.revision, revision);
        assert_eq!(control.catalog_reads(), 0);
        let MethodResult::McpProbe { result } = call(
            &connection,
            99,
            Method::McpCatalog {
                target: SourceTarget::Workspace {
                    directory: workspace.clone(),
                },
                execution_session: Some(fixture.sessions[0].id.clone()),
                id: crate::runtime::identity::McpServerId::new("inventory"),
                expected_revision: revision.clone(),
                kind: CatalogKind::Tools,
            },
        )
        .await
        else {
            panic!("bounded Workspace MCP inventory");
        };
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        assert_eq!(result.revision, revision);
        assert!(result.page.is_none());
        let MethodResult::WorkflowToolCatalog { catalog } = call(
            &connection,
            102,
            Method::WorkflowToolCatalog {
                target: SourceTarget::Workspace {
                    directory: workspace.clone(),
                },
                execution_session: Some(fixture.sessions[0].id.clone()),
                source: Some("inventory".into()),
                cursor: None,
                refresh: false,
                expected_scope: Some(crate::runtime::resources::SourceScope::Workspace),
            },
        )
        .await
        else {
            panic!("bound Workflow MCP catalog");
        };
        assert_eq!(
            catalog.sources[0].state,
            crate::local_runtime::workflow_tools::WorkflowToolSourceState::ConnectionFailed
        );
        assert_eq!(control.catalog_reads(), 0);
        assert_eq!(control.accepted_calls(), 0);
        assert_eq!(
            std::fs::read(workspace.join(".agents/mcp.toml")).unwrap(),
            decoy
        );
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        service.shutdown().await;
    }))
    .await;
}

#[cfg(all(target_os = "linux", feature = "mcp-fixture"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; requires a private local interface"]
async fn bound_workspace_http_uses_scoped_client_environment() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::{configuration::settings::SourceTarget, mcp_probe::McpProbeOutcome};
    use crate::tools::mcp::catalog::CatalogKind;
    use crate::tools::mcp::fixture::streamable_http::{HttpFixtureControl, HttpFixtureServer};
    use axum::response::IntoResponse as _;
    use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService,
    };
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let (listener, guard) =
            crate::tools::mcp::streamable_http::WorkspaceFixtureGuard::bind().await;
        let origin = guard.origin();
        let sentinel = format!("client{}", uuid::Uuid::new_v4().simple());
        let expected = Arc::new(format!("Bearer {sentinel}"));
        let accepted = Arc::new(AtomicUsize::new(0));
        let changed = Arc::new(AtomicUsize::new(0));
        let denied = Arc::new(AtomicUsize::new(0));
        let control = HttpFixtureControl::default();
        let handler = HttpFixtureServer::new(control.clone());
        let mut config = StreamableHttpServerConfig::default();
        config.sse_keep_alive = None;
        config.allowed_hosts = vec![guard.authority()];
        let service = StreamableHttpService::<HttpFixtureServer, LocalSessionManager>::new(
            move || Ok(handler.clone()), Arc::default(), config,
        );
        let app = axum::Router::new().nest_service("/mcp", service).layer(axum::middleware::from_fn({
            let expected = expected.clone();
            let accepted = accepted.clone();
            let changed = changed.clone();
            let denied = denied.clone();
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let expected = expected.clone();
                let accepted = accepted.clone();
                let changed = changed.clone();
                let denied = denied.clone();
                async move {
                    if request.headers().get(http::header::AUTHORIZATION).and_then(|value| value.to_str().ok()) == Some(expected.as_str()) {
                        accepted.fetch_add(1, Ordering::SeqCst);
                        if request.headers().get("x-fixture").is_some_and(|value| value == "changed") {
                            changed.fetch_add(1, Ordering::SeqCst);
                        }
                        next.run(request).await
                    } else {
                        denied.fetch_add(1, Ordering::SeqCst);
                        http::StatusCode::UNAUTHORIZED.into_response()
                    }
                }
            }
        }));
        let server = tokio::spawn(async move {
            let _guard = guard;
            axum::serve(listener, app).await.unwrap();
        });

        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = &fixture.workspaces[0];
        let physical = tempfile::tempdir().unwrap();
        let overlay = physical.path().join("physical");
        std::fs::rename(workspace, &overlay).unwrap();
        std::fs::create_dir_all(overlay.join(".agents")).unwrap();
        let source_document = format!(
            "[mcp_servers.inventory]\nurl = '{origin}/mcp'\nheaders = {{ Authorization = 'Bearer $RUSTX_612_CLIENT_TOKEN' }}\n"
        );
        std::fs::write(overlay.join(".agents/mcp.toml"), &source_document).unwrap();
        crate::launch_fixture::require_mcp_leaf(&overlay, "inspect_inventory", "inventory", &control.echo());
        let host_mcp = fixture.manager.configuration.source_bindings().home_directory.join("rustx/.agents/mcp.toml");
        std::fs::create_dir_all(host_mcp.parent().unwrap()).unwrap();
        std::fs::write(host_mcp, "[mcp_servers.inventory]\nurl = 'http://127.0.0.1:9/mcp'\nsensitive_headers = { Authorization = '$RUSTX_612_HOST_TOKEN' }\n").unwrap();
        let launcher = workspace_overlay_launcher(physical.path(), workspace);
        std::fs::write(&launcher, format!(r#"#!/bin/sh
set -eu
bin=${{0%/*}}
workspace=$(readlink "$bin/workspace")
export RUSTX_612_CLIENT_TOKEN='{sentinel}'
export RUSTX_612_UNREFERENCED='unused-client-value'
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --dev /dev --tmpfs "${{workspace%/*}}" --dir "$HOME" --bind "$bin/physical" "$workspace" -- "$bin/client-real" "$@" --mcp-env inventory '{origin}' RUSTX_612_CLIENT_TOKEN
"#)).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        let endpoint = fixture.manager.execution_endpoint(&fixture.sessions[0].id).unwrap();
        let grant_request = rustx_execution_protocol::mcp_environment::Request {
            service: "inventory".into(), origin: origin.clone(),
            names: std::collections::BTreeSet::from(["RUSTX_612_CLIENT_TOKEN".into()]),
        };
        let deadline = std::time::Instant::now()
            + crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint::MCP_ENVIRONMENT_BUDGET;
        let granted = tokio::task::spawn_blocking(move || {
            let no_cancel = rustx_transcript::runtime::cancellation::CancellationSignal::new();
            endpoint.mcp_environment_by(&grant_request, deadline, &no_cancel)
        })
        .await
        .unwrap()
        .unwrap_or_else(|error| panic!("Client grant failed: {:?}", error.kind()));
        assert!(granted.len() == 1 && granted.get("RUSTX_612_CLIENT_TOKEN") == Some(&sentinel));
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let revision = crate::local_runtime::settings::revision(Some(source_document.as_bytes()));
        let target = SourceTarget::Workspace { directory: workspace.clone() };
        let MethodResult::McpProbe { result: probe } = call(&connection, 701, Method::McpProbe {
            target: target.clone(), execution_session: Some(fixture.sessions[0].id.clone()),
            id: crate::runtime::identity::McpServerId::new("inventory"), expected_revision: revision.clone(),
        }).await else { panic!("Client-scoped workspace MCP probe"); };
        assert_eq!(probe.outcome, McpProbeOutcome::Reachable,
            "authorized requests: {}; unauthorized requests: {}", accepted.load(Ordering::SeqCst), denied.load(Ordering::SeqCst));
        let MethodResult::McpProbe { result: catalog } = call(&connection, 702, Method::McpCatalog {
            target: target.clone(), execution_session: Some(fixture.sessions[0].id.clone()),
            id: crate::runtime::identity::McpServerId::new("inventory"), expected_revision: revision,
            kind: CatalogKind::Tools,
        }).await else { panic!("Client-scoped workspace MCP catalog"); };
        assert_eq!(catalog.outcome, McpProbeOutcome::Reachable);
        assert_eq!(catalog.page.unwrap().tools.len(), 5);
        let MethodResult::WorkflowToolCatalog { catalog } = call(&connection, 703, Method::WorkflowToolCatalog {
            target, execution_session: Some(fixture.sessions[0].id.clone()),
            source: Some("inventory".into()), cursor: None, refresh: false,
            expected_scope: Some(crate::runtime::resources::SourceScope::Workspace),
        }).await else { panic!("Client-scoped Workflow MCP catalog"); };
        assert_eq!(catalog.sources[0].state, crate::local_runtime::workflow_tools::WorkflowToolSourceState::Listed);
        assert_eq!(catalog.sources[0].tools.len(), 5);
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture.manager.configuration_runtime(&fixture.sessions[0].id).unwrap();
        let resources = runtime.runtime_resources();
        let directory = runtime.capability().build_code_directory(resources.capability());
        let cancellation = rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
        );
        let method = ["mcp__inventory".to_owned(), control.echo()];
        let (registration, _) = directory.resolve(&method, &cancellation).await.unwrap();
        let tool = &registration.definition;
        assert!(matches!(&tool.origin,
            rustx_transcript::tools::types::ToolOrigin::Mcp { server_id, source: Some(source), .. }
                if server_id.as_str() == "inventory" && source == "workspace"));
        let encoded = serde_json::to_string(tool).unwrap();
        assert!(!encoded.contains(&sentinel));
        assert_eq!(serde_json::from_str::<rustx_transcript::tools::types::ToolDefinition>(&encoded).unwrap(), *tool);
        assert_eq!(serde_json::to_value(&tool.origin).unwrap()["mcp"]["source"], "workspace");
        let exported = crate::observation::capability_source::CapabilityReadSource::new(
            Arc::clone(runtime.runtime_resources().capability()), runtime.capability().availability(),
        );
        let view = exported.header();
        assert!(!serde_json::to_string(&exported).unwrap().contains(&sentinel));
        assert!(!view.tools.iter().any(|candidate| candidate.name == tool.name));
        assert!(view.sources.iter().any(|source| matches!(
            &source.source,
            crate::observation::capability_source::CapabilitySourceDescriptor::Mcp { server_id }
                if server_id.as_str() == "inventory"
        )));
        assert_eq!(changed.load(Ordering::SeqCst), 0);

        std::fs::write(overlay.join(".agents/mcp.toml"), format!(
            "[mcp_servers.inventory]\nurl = '{origin}/mcp'\nheaders = {{ Authorization = 'Bearer $RUSTX_612_CLIENT_TOKEN', X-Fixture = 'changed' }}\n"
        )).unwrap();
        fixture.manager.reconcile_configuration(&crate::local_runtime::configuration::settings::SourceTarget::Workspace {
            directory: workspace.clone(),
        }).await.unwrap();
        let change = applied(&fixture, 0).await;
        assert_eq!(change.units[&ApplyUnit::Capabilities], UnitApplication::Applied);
        let refreshed = runtime.runtime_resources();
        assert_ne!(resources.revision(), refreshed.revision());
        let replacement = runtime.capability().build_code_directory(refreshed.capability());
        let (current, _) = replacement.resolve(&method, &cancellation).await.unwrap();
        assert_eq!(current.definition.origin, tool.origin);
        let catalogs = configuration_catalogs(&runtime.tool_runtime().durable_store());
        assert!(catalogs.iter().all(|catalog| !catalog.to_string().contains(&sentinel)));
        let workflow = catalogs.last().unwrap()["tools"].as_array().unwrap().iter()
            .find(|entry| entry["name"] == "inspect_inventory").unwrap();
        let before = workflow["before"]["runs"]["sources"]["inventory"].as_str().unwrap();
        let after = workflow["after"]["runs"]["sources"]["inventory"].as_str().unwrap();
        assert_ne!(before, after);
        assert!(changed.load(Ordering::SeqCst) > 0);
        assert!(accepted.load(Ordering::SeqCst) > 0);
        assert_eq!(denied.load(Ordering::SeqCst), 0);
        assert!(!workspace.exists());
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        server.abort();
        let _ = server.await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn workspace_catalog_follows_the_live_session_context() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{
            ErrorData, JsonRpcVersion, Method, MethodResult, Request, RequestId, Response,
            WorkspaceCatalogAuthority,
        },
    };
    use crate::local_runtime::configuration::settings::SourceTarget;
    use std::path::Path;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 2).await;
        let workspace = fixture.workspaces[0].clone();
        std::fs::create_dir_all(workspace.join(".agents/skills/authored-skill")).unwrap();
        std::fs::write(
            workspace.join(".agents/mcp.toml"),
            "[mcp_servers.authored]\nurl = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(".agents/skills/authored-skill/SKILL.md"),
            "---\nname: authored-skill\ndescription: Authored skill\n---\nBody\n",
        )
        .unwrap();
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;

        let mcp_read = |session_id: &SessionId, dir: &Path| Method::McpSourceRead {
            cursor: None,
            target: SourceTarget::Workspace {
                directory: dir.to_path_buf(),
            },
            execution_session: session_id.clone(),
        };
        let skills_list = |session_id: &SessionId, dir: &Path| Method::SkillsList {
            target: SourceTarget::Workspace {
                directory: dir.to_path_buf(),
            },
            execution_session: Some(session_id.clone()),
            offset: 0,
            limit: 32,
            expected_revision: None,
        };

        let endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        let MethodResult::McpSource {
            authority, source, ..
        } = call(
            &connection,
            1,
            mcp_read(&fixture.sessions[0].id, &workspace),
        )
        .await
        else {
            panic!("expected MCP source from the Client");
        };
        assert_eq!(authority, WorkspaceCatalogAuthority::Client);
        assert!(source.is_some());

        let MethodResult::Skills { page, authority } = call(
            &connection,
            2,
            skills_list(&fixture.sessions[0].id, &workspace),
        )
        .await
        else {
            panic!("expected Workspace Skills from the Client");
        };
        assert_eq!(authority, WorkspaceCatalogAuthority::Client);
        assert!(page.data.iter().any(|s| s.catalog.name == "authored-skill"));

        endpoint.settle().await.unwrap();
        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(3),
                call: mcp_read(&fixture.sessions[0].id, &workspace),
            })
            .await;
        let Response::Failure(failure) = response else {
            panic!("claimed Session without live Client must refuse McpSourceRead");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));

        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(4),
                call: skills_list(&fixture.sessions[0].id, &workspace),
            })
            .await;
        let Response::Failure(failure) = response else {
            panic!("claimed Session without live Client must refuse SkillsList");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));

        let (fenced_binding, _) =
            rustx_execution_server::Binding::reserve(rustx_execution_server::Reservation {
                environment: rustx_execution_protocol::EnvironmentId::new("env"),
                instance: rustx_execution_protocol::ClientInstanceId::new("lost-instance"),
                generation: rustx_execution_protocol::Generation::new(std::num::NonZeroU64::MIN),
                required_capabilities: std::collections::BTreeSet::new(),
            })
            .unwrap();
        let durable_fence = fenced_binding
            .retain_recovery_fence(
                fixture.manager.configuration.runtime_root(),
                &fenced_binding.admission().session(
                    rustx_execution_protocol::SessionId::new(fixture.sessions[1].id.as_str()),
                    rustx_execution_protocol::Generation::new(std::num::NonZeroU64::MIN),
                    fixture.workspaces[1].clone(),
                ),
            )
            .unwrap();
        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(5),
                call: mcp_read(&fixture.sessions[1].id, &fixture.workspaces[1]),
            })
            .await;
        let Response::Failure(failure) = response else {
            panic!("durable recovery fence must refuse McpSourceRead");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));
        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(6),
                call: skills_list(&fixture.sessions[1].id, &fixture.workspaces[1]),
            })
            .await;
        let Response::Failure(failure) = response else {
            panic!("durable recovery fence must refuse SkillsList");
        };
        assert_eq!(failure.error.data, Some(ErrorData::ExecutionUnavailable));
        drop(durable_fence);
        let _ = fixture.host.drain().await;
    }))
    .await;
}

fn python_fallback_packages(
    workspace: &std::path::Path,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let tools = workspace.join(".agents/tools");
    let healthy = tools.join("healthy-pkg");
    let incomplete = tools.join("incomplete-pkg");
    for root in [&healthy, &incomplete] {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("server.py"), "VERSION = 1\n").unwrap();
        std::fs::write(root.join("requirements.txt"), []).unwrap();
    }
    for index in 0..=rustx_execution_protocol::mcp::MAX_SOURCE_WATCH_DIRECTORIES {
        std::fs::create_dir_all(incomplete.join(format!("d{index:03}"))).unwrap();
    }
    std::fs::write(incomplete.join("d000/helper.py"), "HELPER = 1\n").unwrap();
    (healthy, incomplete)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selective_python_watch_fallback_skips_healthy_siblings() {
    python_watch_fallback(false).await;
}

#[tokio::test]
async fn selective_python_watch_fallback_recovers_after_configuration_read_failure() {
    python_watch_fallback(true).await;
}

#[allow(clippy::too_many_lines)]
async fn python_watch_fallback(fail_configuration_read: bool) {
    use rustx_declarations::capabilities::source::ToolSourceId;
    use rustx_execution_protocol::{
        Bootstrap, BootstrapEndpoint, ClientReply, ClientRequest, ControlHelloReply,
        DataHelloReply, PeerHello, ReadError,
        mcp::{PythonSourceReply, PythonSourceRequest},
        transport::{read_record, write_record},
    };
    use std::collections::BTreeMap;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::sync::Mutex;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (healthy, incomplete) = python_fallback_packages(&fixture.workspaces[0]);

        let machine = fixture.reserve_execution_machine().await;
        let scratch = tempfile::tempdir().unwrap();
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let proxy_path = scratch.path().canonicalize().unwrap().join("proxy.sock");
        let proxy = std::os::unix::net::UnixListener::bind(&proxy_path).unwrap();
        let mut bootstrap: Bootstrap =
            read_record(&mut std::fs::File::open(machine.bootstrap_path()).unwrap()).unwrap();
        let BootstrapEndpoint::Unix {
            socket_path: server_socket,
        } = bootstrap.endpoint
        else {
            panic!("local execution endpoint");
        };
        bootstrap.endpoint = BootstrapEndpoint::Unix {
            socket_path: proxy_path,
        };
        let bundle = scratch.path().join("binding");
        let mut bundle_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&bundle)
            .unwrap();
        write_record(&mut bundle_file, &bootstrap).unwrap();
        drop(bundle_file);

        let binary = std::env::current_exe()
            .unwrap()
            .with_file_name("rustx-execution-client");
        let mut client = tokio::process::Command::new(binary)
            .arg("--binding-file")
            .arg(bundle.canonicalize().unwrap())
            .current_dir("/")
            .env_clear()
            .env("HOME", &fixture.manager.configuration.source_bindings().home_directory)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        let crate::local_runtime::session_runtime_manager::ExecutionListener::Unix(server_listener) =
            machine.listener()
        else {
            panic!("Unix listener");
        };
        let server_listener = server_listener.try_clone().unwrap();
        let capture_counts = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
        let counts_wire = capture_counts.clone();
        let (arm_failure, arm_wire) = std::sync::mpsc::channel();
        let (injected, mut injected_wire) = tokio::sync::oneshot::channel();
        let (fail_next_read, requested_failure) = std::sync::mpsc::channel();
        let (observed_read, mut read_observation) = tokio::sync::mpsc::unbounded_channel();
        let endpoint_ref = machine.clone();
        let (live_tx, live_rx) = tokio::sync::oneshot::channel();
        let proxy_join = std::thread::spawn(move || {
            use rustx_execution_protocol::machine::MachineRequest;

            let (mut data_peer, _) = proxy.accept().unwrap();
            let mut data_server = std::os::unix::net::UnixStream::connect(&server_socket).unwrap();
            let (server_data_accepted, _) = server_listener.accept().unwrap();
            let endpoint_data = endpoint_ref.clone();
            let admit_data =
                std::thread::spawn(move || endpoint_data.admit_local_stream(server_data_accepted));
            let hello: PeerHello = read_record(&mut data_peer).unwrap();
            write_record(&mut data_server, &hello).unwrap();
            let reply: DataHelloReply = read_record(&mut data_server).unwrap();
            write_record(&mut data_peer, &reply).unwrap();
            admit_data.join().unwrap().unwrap();

            let (mut ctrl_peer, _) = proxy.accept().unwrap();
            let mut ctrl_server = std::os::unix::net::UnixStream::connect(&server_socket).unwrap();
            let (server_ctrl_accepted, _) = server_listener.accept().unwrap();
            let endpoint_ctrl = endpoint_ref.clone();
            let admit_ctrl =
                std::thread::spawn(move || endpoint_ctrl.admit_local_stream(server_ctrl_accepted));
            let hello: PeerHello = read_record(&mut ctrl_peer).unwrap();
            write_record(&mut ctrl_server, &hello).unwrap();
            let reply: ControlHelloReply = read_record(&mut ctrl_server).unwrap();
            write_record(&mut ctrl_peer, &reply).unwrap();
            admit_ctrl.join().unwrap().unwrap();
            let _ = live_tx.send(());

            let exchange_data = std::thread::spawn(move || {
                let mut fail_reads = false;
                let mut affected_capture = None;
                let mut captured_digest = None;
                let mut injected = Some(injected);
                while let Ok(wire) = read_record::<MachineRequest>(&mut data_server) {
                    let req = match &wire {
                        MachineRequest::Session { request, .. } => request.clone(),
                        MachineRequest::Ping => ClientRequest::Ping,
                        _ => {
                            write_record(&mut data_peer, &wire).unwrap();
                            let reply = read_record::<ClientReply>(&mut data_peer).unwrap();
                            write_record(&mut data_server, &reply).unwrap();
                            continue;
                        }
                    };
                    if let ClientRequest::PythonSource(PythonSourceRequest::Inspect {
                        name, key, ..
                    }) = &req
                    {
                        *counts_wire.lock().unwrap().entry(name.clone()).or_insert(0) += 1;
                        if name == "incomplete-pkg" && arm_wire.try_recv().is_ok() {
                            affected_capture = Some(key.clone());
                        }
                    }
                    if write_record(&mut data_peer, &wire).is_err() {
                        break;
                    }
                    let Ok(mut reply) = read_record::<ClientReply>(&mut data_peer) else {
                        break;
                    };
                    match (&req, &reply) {
                        (
                            _,
                            ClientReply::ConfigWatch(
                                rustx_execution_protocol::watch::ConfigWatchReply::Drained(batch),
                            ),
                        ) if fail_configuration_read => {
                            let mut batch = batch.clone();
                            batch.changed_paths.clear();
                            batch.resync_required = false;
                            reply = ClientReply::ConfigWatch(
                                rustx_execution_protocol::watch::ConfigWatchReply::Drained(batch),
                            );
                        }
                        (
                            ClientRequest::PythonSource(
                                PythonSourceRequest::Inspect { key, .. } | PythonSourceRequest::State { key },
                            ),
                            ClientReply::PythonSource(PythonSourceReply::Captured { digest, .. }),
                        ) if affected_capture.as_ref() == Some(key) => {
                            affected_capture = None;
                            captured_digest = Some(digest.clone());
                        }
                        (ClientRequest::ReadRange { relative_path, .. }, _) if relative_path == std::path::Path::new("rustx.toml") =>
                        {
                            if let Some(digest) = captured_digest.take() {
                                fail_reads = true;
                                injected.take().unwrap().send(digest).unwrap();
                            } else if let Ok(retry) = requested_failure.try_recv() {
                                fail_reads = retry != 0;
                                if fail_reads {
                                    observed_read.send(retry).unwrap();
                                }
                            }
                            if fail_reads {
                                reply = ClientReply::Error { kind: ReadError::Unavailable };
                            }
                        }
                        _ => {}
                    }
                    if write_record(&mut data_server, &reply).is_err() {
                        break;
                    }
                }
            });
            let mut ctrl_peer_rx = ctrl_peer.try_clone().unwrap();
            let mut ctrl_server_tx = ctrl_server.try_clone().unwrap();
            let ctrl_s2c = std::thread::spawn(move || {
                let _ = std::io::copy(&mut ctrl_server, &mut ctrl_peer);
            });
            let ctrl_c2s = std::thread::spawn(move || {
                let _ = std::io::copy(&mut ctrl_peer_rx, &mut ctrl_server_tx);
            });
            let _ = exchange_data.join();
            let _ = ctrl_s2c.join();
            let _ = ctrl_c2s.join();
        });
        live_rx.await.unwrap();
        let endpoint = fixture.manager.bind_existing_session_workspace(&fixture.sessions[0].id).await.unwrap();

        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        let healthy_source = ToolSourceId::ManagedPython("healthy-pkg".into());
        let incomplete_source = ToolSourceId::ManagedPython("incomplete-pkg".into());
        let digest = |snapshot: &crate::runtime::resources::RuntimeResourceSnapshot,
                      source: &ToolSourceId| {
            snapshot.managed_python_catalog().packages()[source]
                .as_ref()
                .unwrap()
                .source_digest()
                .to_owned()
        };
        let initial_healthy = digest(&runtime.runtime_resources(), &healthy_source);
        let initial_incomplete = digest(&runtime.runtime_resources(), &incomplete_source);
        assert_eq!(capture_counts.lock().unwrap().get("healthy-pkg"), Some(&1));
        assert_eq!(
            capture_counts.lock().unwrap().get("incomplete-pkg"),
            Some(&1)
        );

        let (registered, observed) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watch = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        observed.await.unwrap();
        let healthy_after_register = *capture_counts.lock().unwrap().get("healthy-pkg").unwrap();
        let incomplete_after_register = *capture_counts
            .lock()
            .unwrap()
            .get("incomplete-pkg")
            .unwrap();
        assert_eq!(healthy_after_register, 2);
        assert_eq!(incomplete_after_register, 2);

        let watch_owner = endpoint.control().unwrap();
        if fail_configuration_read {
            let unmonitored_file = incomplete.join("d000/helper.py");
            fixture.manager.configuration.test_hooks.insert("before_bound_python_fallback_read", move || {
                std::fs::write(unmonitored_file, "HELPER = 2\n").unwrap();
                arm_failure.send(()).unwrap();
            });
        }
        let (resume, parked) = std::sync::mpsc::channel();
        let (fallback_tx, fallback_rx) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_python_fallback_checked",
            move || {
                fallback_tx.send(()).unwrap();
                let _ = parked.recv();
            },
        );
        fallback_rx.await.unwrap();
        assert_eq!(
            capture_counts.lock().unwrap().get("healthy-pkg"),
            Some(&healthy_after_register)
        );
        assert_eq!(
            capture_counts.lock().unwrap().get("incomplete-pkg"),
            Some(&(incomplete_after_register + 1))
        );
        assert_eq!(
            digest(&runtime.runtime_resources(), &healthy_source),
            initial_healthy
        );
        assert_eq!(
            digest(&runtime.runtime_resources(), &incomplete_source),
            initial_incomplete
        );

        if fail_configuration_read {
            let captured = injected_wire.try_recv().expect("one configuration read failed after the updated package was captured");
            assert_ne!(captured, initial_incomplete);
            assert!(fixture.manager.applications.lock().latest_bound_source(id.as_str()).is_none());
            assert!(endpoint.control().unwrap().same_pair(&watch_owner));
            let failed = settled(&fixture, 0).await;
            assert!(matches!(failed.units[&ApplyUnit::Capabilities], UnitApplication::Failed { .. }));
            stop.cancel();
            resume.send(()).unwrap();
            watch.await.unwrap();
            let recheck = || {
                let manager = fixture.manager.clone();
                let id = id.clone();
                let endpoint = endpoint.clone();
                let watch_owner = watch_owner.clone();
                let incomplete = std::collections::BTreeSet::from([incomplete_source.clone()]);
                tokio::task::spawn_blocking(move || {
                    manager.observe_incomplete_bound_python(&id, &endpoint, watch_owner, &incomplete)
                })
            };
            for round in 1..=2 {
                fail_next_read.send(round).unwrap();
                assert!(!recheck().await.unwrap());
                assert_eq!(read_observation.try_recv().unwrap(), round);
                let view = fixture.manager.configuration_application(id).unwrap();
                assert_eq!(view, failed);
                assert_eq!(digest(&runtime.runtime_resources(), &incomplete_source), initial_incomplete);
            }
            fail_next_read.send(0).unwrap();
            assert!(recheck().await.unwrap());
            let adopted = applied(&fixture, 0).await;
            assert_eq!(adopted.units[&ApplyUnit::Capabilities], UnitApplication::Applied);
            assert_eq!(digest(&runtime.runtime_resources(), &incomplete_source), captured);
            assert_eq!(digest(&runtime.runtime_resources(), &healthy_source), initial_healthy);
            assert!(endpoint.control().unwrap().same_pair(&watch_owner));
            assert_eq!(capture_counts.lock().unwrap()["healthy-pkg"], healthy_after_register + 1);
            assert_eq!(capture_counts.lock().unwrap()["incomplete-pkg"], incomplete_after_register + 2);
            assert_eq!(fixture.host.drain().await, [] as [String; 0]);
            assert!(client.wait().await.unwrap().success());
            proxy_join.join().unwrap();
            return;
        }
        resume.send(()).unwrap();

        let mut settlement = super::SettlementReceiptWait::capture(&runtime);
        runtime.submit_inbound(input("request-A")).await.unwrap();
        fixture.gates[0].wait_entered().await;
        let running = runtime.configuration_cut().admitted_attempt.unwrap();
        let frozen = runtime.runtime_resources();
        let (resynced_tx, resynced_rx) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                resynced_tx.send(()).unwrap();
            },
        );
        std::fs::write(healthy.join("server.py"), "VERSION = 2\n").unwrap();
        resynced_rx.await.unwrap();
        let staged = settled(&fixture, 0).await;
        assert_eq!(staged.units[&ApplyUnit::Capabilities], UnitApplication::Ready);
        stop.cancel();
        watch.await.unwrap();
        let desired = |source: &ToolSourceId| {
            let application = fixture.manager.applications.lock();
            let (capture, _) = application.latest_bound_source(id.as_str()).unwrap();
            capture.managed_python.packages()[source].as_ref().unwrap().source_digest().to_owned()
        };
        let healthy_update = desired(&healthy_source);
        assert_ne!(healthy_update, initial_healthy);
        assert_eq!(desired(&incomplete_source), initial_incomplete);
        let before = capture_counts.lock().unwrap().clone();

        std::fs::write(incomplete.join("d000/helper.py"), "HELPER = 2\n").unwrap();
        assert!(tokio::task::spawn_blocking({
            let manager = fixture.manager.clone();
            let id = id.clone();
            let endpoint = endpoint.clone();
            let incomplete_source = incomplete_source.clone();
            move || manager.observe_incomplete_bound_python(&id, &endpoint, endpoint.control().unwrap(), &std::collections::BTreeSet::from([incomplete_source]))
        }).await.unwrap());
        let staged = settled(&fixture, 0).await;
        assert_eq!(staged.units[&ApplyUnit::Capabilities], UnitApplication::Ready);
        assert_eq!(desired(&healthy_source), healthy_update);
        let incomplete_update = desired(&incomplete_source);
        assert_ne!(incomplete_update, initial_incomplete);
        {
            let counts = capture_counts.lock().unwrap();
            assert_eq!(counts["healthy-pkg"], before["healthy-pkg"]);
            assert_eq!(counts["incomplete-pkg"], before["incomplete-pkg"] + 1);
        }
        assert_eq!(runtime.configuration_cut().admitted_attempt, Some(running.clone()));
        assert_eq!(digest(&runtime.runtime_resources(), &healthy_source), initial_healthy);
        assert_eq!(digest(&runtime.runtime_resources(), &incomplete_source), initial_incomplete);
        fixture.gates[0].release();
        settlement.wait().await;
        applied(&fixture, 0).await;
        runtime.submit_inbound(input("request-B")).await.unwrap();
        fixture.gates[1].wait_entered().await;
        assert_ne!(runtime.configuration_cut().admitted_attempt, Some(running));
        assert_eq!(digest(&runtime.runtime_resources(), &healthy_source), healthy_update);
        assert_eq!(digest(&runtime.runtime_resources(), &incomplete_source), incomplete_update);
        assert_eq!(digest(&frozen, &healthy_source), initial_healthy);
        assert_eq!(digest(&frozen, &incomplete_source), initial_incomplete);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(fixture.provider.request_bodies().len(), 2);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        let _ = proxy_join.join();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_python_recheck_fences_older_session_settings() {
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{ErrorData, JsonRpcVersion, Method, Request, RequestId, Response},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};
    use crate::runtime::driver::Gate;
    use rustx_declarations::capabilities::source::ToolSourceId;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (_, incomplete) = python_fallback_packages(&fixture.workspaces[0]);
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = fixture.sessions[0].id.clone();
        let endpoint = fixture.manager.execution_endpoint(&id).unwrap();
        let lane = endpoint.control().unwrap();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        let source = ToolSourceId::ManagedPython("incomplete-pkg".into());
        let active_digest = || {
            runtime
                .runtime_resources()
                .managed_python_catalog()
                .packages()[&source]
                .as_ref()
                .unwrap()
                .source_digest()
                .to_owned()
        };
        let original_digest = active_digest();
        let recheck = || {
            tokio::task::spawn_blocking({
                let manager = fixture.manager.clone();
                let id = id.clone();
                let endpoint = endpoint.clone();
                let lane = lane.clone();
                let incomplete = std::collections::BTreeSet::from([source.clone()]);
                move || manager.observe_incomplete_bound_python(&id, &endpoint, lane, &incomplete)
            })
        };
        let observation = || {
            let application = fixture.manager.applications.lock();
            let manifest = application
                .bound_source_reads(id.as_str(), &lane)
                .unwrap()
                .python_manifest
                .clone()
                .expect("captured Python manifest");
            (application.bound_source_cut(&id), manifest)
        };
        let helper = incomplete.join("d000/helper.py");
        let hooks = &fixture.manager.configuration.test_hooks;

        std::fs::write(&helper, "HELPER = 2\n").unwrap();
        hooks.fail_once("bound_workspace_verification_unavailable");
        assert!(recheck().await.unwrap());
        let failure = settled(&fixture, 0).await;
        assert!(matches!(
            failure.units[&ApplyUnit::Capabilities],
            UnitApplication::Failed { .. }
        ));
        assert!(
            fixture
                .manager
                .applications
                .lock()
                .latest_bound_source(id.as_str())
                .is_none()
        );
        let (cut_b, manifest_b) = observation();

        let gate = Arc::new(Gate::default());
        let _release = gate.arm_scoped();
        hooks.insert("before_capture_verification", {
            let gate = gate.clone();
            move || gate.enter()
        });
        let connection = AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        let (revision, original) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        let write = tokio::spawn({
            let session_id = id.clone();
            async move {
                connection
                    .handle_request(Request {
                        jsonrpc: JsonRpcVersion::V2,
                        id: RequestId::Integer(1),
                        call: Method::SessionInputsWrite {
                            resource_upload: None,
                            plugin_edit: None,
                            session_id,
                            expected_revision: revision,
                            session_config: Some(SessionInputChange::Replace(
                                SessionConfigContent(
                                    "[tool_deadline_policy]\nhard_deadline_seconds=12.345\n".into(),
                                ),
                            )),
                            session_resources: None,
                        },
                    })
                    .await
            }
        });
        gate.wait_entered_async().await;

        std::fs::write(&helper, "HELPER = 3\n").unwrap();
        hooks.fail_once("bound_workspace_verification_unavailable");
        assert!(
            !recheck().await.unwrap(),
            "the identical failure does not republish"
        );
        let (cut_c, manifest_c) = observation();
        assert_ne!(
            manifest_c, manifest_b,
            "the failed recheck observed the new package"
        );
        assert_eq!(cut_c.0, cut_b.0);
        assert!(cut_c.1 > cut_b.1);
        assert_eq!(
            fixture.manager.configuration_application(&id).unwrap(),
            failure
        );

        gate.release();
        let Response::Failure(rejected) = write.await.unwrap() else {
            panic!("settings accepted a snapshot predating the failed recheck");
        };
        assert_eq!(
            rejected.error.data,
            Some(ErrorData::SessionInputSourceChanged)
        );
        assert_eq!(
            fixture.manager.sessions.read_settings(&id).await.unwrap(),
            (revision, original)
        );
        assert_eq!(
            fixture.manager.configuration_application(&id).unwrap(),
            failure
        );
        assert_eq!(active_digest(), original_digest);

        assert!(recheck().await.unwrap());
        applied(&fixture, 0).await;
        assert_eq!(observation().1, manifest_c);
        assert_ne!(active_digest(), original_digest);
        assert!(endpoint.control().unwrap().same_pair(&lane));
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unchanged_client_observations_do_not_conflict_with_session_settings() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};
    use crate::runtime::driver::Gate;
    use rustx_declarations::capabilities::source::ToolSourceId;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        python_fallback_packages(&fixture.workspaces[0]);
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = fixture.sessions[0].id.clone();
        let endpoint = fixture.manager.execution_endpoint(&id).unwrap();
        let lane = endpoint.control().unwrap();
        assert!(
            tokio::task::spawn_blocking({
                let manager = fixture.manager.clone();
                let id = id.clone();
                let endpoint = endpoint.clone();
                let lane = lane.clone();
                move || manager.observe_bound_source(&id, &endpoint, lane, true)
            })
            .await
            .unwrap()
        );
        applied(&fixture, 0).await;

        let connection = Arc::new(AppServerConnection::new(fixture.host.clone()));
        initialize(&connection).await;
        for subset in [true, false] {
            let gate = Arc::new(Gate::default());
            let _release = gate.arm_scoped();
            fixture
                .manager
                .configuration
                .test_hooks
                .insert("before_capture_verification", {
                    let gate = gate.clone();
                    move || gate.enter()
                });
            let (revision, _) = fixture.manager.sessions.read_settings(&id).await.unwrap();
            let request_id: u32 = if subset { 12345 } else { 12346 };
            let deadline = rustx_execution_protocol::Seconds::from_millis(request_id.into());
            let config = SessionConfigContent(format!(
                "[tool_deadline_policy]\nhard_deadline_seconds={deadline}\n"
            ));
            let write = tokio::spawn({
                let connection = connection.clone();
                let session_id = id.clone();
                let config = config.clone();
                async move {
                    call(
                        &connection,
                        request_id.into(),
                        Method::SessionInputsWrite {
                            resource_upload: None,
                            plugin_edit: None,
                            session_id,
                            expected_revision: revision,
                            session_config: Some(SessionInputChange::Replace(config)),
                            session_resources: None,
                        },
                    )
                    .await
                }
            });
            gate.wait_entered_async().await;
            let cut = || fixture.manager.applications.lock().bound_source_cut(&id);
            let before = cut();
            let observed = tokio::task::spawn_blocking({
                let manager = fixture.manager.clone();
                let id = id.clone();
                let endpoint = endpoint.clone();
                let lane = lane.clone();
                move || {
                    if subset {
                        manager.observe_incomplete_bound_python(
                            &id,
                            &endpoint,
                            lane,
                            &std::collections::BTreeSet::from([ToolSourceId::ManagedPython(
                                "incomplete-pkg".into(),
                            )]),
                        )
                    } else {
                        manager.observe_bound_source(&id, &endpoint, lane, false)
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(observed, !subset);
            let after = cut();
            assert_eq!((after.0, after.1), (before.0, before.1));
            assert!(after.2 > before.2);
            gate.release();
            let MethodResult::SessionInputsWritten { revision: written } = write.await.unwrap()
            else {
                panic!("unchanged source must allow the settings commit");
            };
            assert_eq!(written, revision + 1);
            let (actual, settings) = fixture.manager.sessions.read_settings(&id).await.unwrap();
            assert_eq!(actual, written);
            assert_eq!(settings.session_config, Some(config));
            applied(&fixture, 0).await;
        }
        assert!(endpoint.control().unwrap().same_pair(&lane));
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_input_commit_fences_a_parked_python_fallback() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::session_inputs::{SessionConfigContent, SessionInputChange};
    use rustx_declarations::capabilities::source::ToolSourceId;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let (_, incomplete) = python_fallback_packages(&fixture.workspaces[0]);
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = fixture.sessions[0].id.clone();
        let endpoint = fixture.manager.execution_endpoint(&id).unwrap();
        tokio::task::spawn_blocking({
            let manager = fixture.manager.clone();
            let id = id.clone();
            let endpoint = endpoint.clone();
            move || manager.observe_bound_source(&id, &endpoint, endpoint.control().unwrap(), true)
        })
        .await
        .unwrap();
        applied(&fixture, 0).await;

        std::fs::write(incomplete.join("d000/helper.py"), "HELPER = 2\n").unwrap();
        let (captured, waiting) = tokio::sync::oneshot::channel();
        let (release, parked) = std::sync::mpsc::channel();
        fixture.manager.configuration.test_hooks.insert(
            "before_bound_python_fallback_read",
            move || {
                captured.send(()).unwrap();
                parked.recv().unwrap();
            },
        );
        let old = tokio::task::spawn_blocking({
            let manager = fixture.manager.clone();
            let id = id.clone();
            move || {
                manager.observe_incomplete_bound_python(
                    &id,
                    &endpoint,
                    endpoint.control().unwrap(),
                    &std::collections::BTreeSet::from([ToolSourceId::ManagedPython(
                        "incomplete-pkg".into(),
                    )]),
                )
            }
        });
        waiting.await.unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let (revision, _) = fixture.manager.sessions.read_settings(&id).await.unwrap();
        let session_config =
            SessionConfigContent("[tool_deadline_policy]\nhard_deadline_seconds=12.345\n".into());
        let MethodResult::SessionInputsWritten { revision: written } = call(
            &connection,
            1,
            Method::SessionInputsWrite {
                resource_upload: None,
                plugin_edit: None,
                session_id: id.clone(),
                expected_revision: revision,
                session_config: Some(SessionInputChange::Replace(session_config.clone())),
                session_resources: None,
            },
        )
        .await
        else {
            panic!("committed Session configuration");
        };
        assert_eq!(written, revision + 1);
        let adopted = applied(&fixture, 0).await.desired;
        release.send(()).unwrap();
        assert!(!old.await.unwrap(), "the obsolete fallback did not publish");
        let (persisted_revision, persisted) =
            fixture.manager.sessions.read_settings(&id).await.unwrap();
        assert_eq!(persisted_revision, written);
        assert_eq!(persisted.session_config, Some(session_config));
        assert_eq!(
            fixture
                .manager
                .configuration_application(&id)
                .unwrap()
                .desired,
            adopted
        );
        {
            let application = fixture.manager.applications.lock();
            let (source, _) = application.latest_bound_source(id.as_str()).unwrap();
            assert_eq!(source.input.authoring, persisted.input().authoring);
        }
        assert_eq!(fixture.provider.request_bodies().len(), 0);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

struct ConfigWatchWireTelemetry {
    sync_count: std::sync::atomic::AtomicUsize,
    drain_count: std::sync::atomic::AtomicUsize,
    legacy_poll_count: std::sync::atomic::AtomicUsize,
    python_inspect_count: std::sync::atomic::AtomicUsize,
    inject_coverage_lost_drains: std::sync::atomic::AtomicUsize,
    inject_incomplete_syncs: std::sync::atomic::AtomicUsize,
    cancelled_contexts: std::sync::Mutex<Vec<rustx_execution_protocol::machine::ContextId>>,
}

impl ConfigWatchWireTelemetry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            sync_count: std::sync::atomic::AtomicUsize::new(0),
            drain_count: std::sync::atomic::AtomicUsize::new(0),
            legacy_poll_count: std::sync::atomic::AtomicUsize::new(0),
            python_inspect_count: std::sync::atomic::AtomicUsize::new(0),
            inject_coverage_lost_drains: std::sync::atomic::AtomicUsize::new(0),
            inject_incomplete_syncs: std::sync::atomic::AtomicUsize::new(0),
            cancelled_contexts: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn arm_coverage_lost_drains(&self, count: usize) {
        self.inject_coverage_lost_drains
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    fn arm_incomplete_syncs(&self, count: usize) {
        self.inject_incomplete_syncs
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    fn take_coverage_lost_drain(&self) -> bool {
        self.inject_coverage_lost_drains
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
    }

    fn take_incomplete_sync(&self) -> bool {
        self.inject_incomplete_syncs
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
    }

    fn syncs(&self) -> usize {
        self.sync_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn drains(&self) -> usize {
        self.drain_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn legacy_polls(&self) -> usize {
        self.legacy_poll_count
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn python_inspects(&self) -> usize {
        self.python_inspect_count
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn cancelled_count(&self) -> usize {
        self.cancelled_contexts.lock().unwrap().len()
    }
}

async fn start_proxied_execution_machine(
    fixture: &Fixture,
) -> (
    tokio::process::Child,
    Arc<ConfigWatchWireTelemetry>,
    std::thread::JoinHandle<()>,
    tempfile::TempDir,
) {
    use rustx_execution_protocol::{
        Bootstrap, BootstrapEndpoint, ClientReply, ClientRequest, ControlHelloReply, ControlPoll,
        ControlRequest, ControlTurn, DataHelloReply, PeerHello,
        machine::MachineRequest,
        mcp::PythonSourceRequest,
        transport::{read_record, write_record},
        watch::{ConfigWatchReply, ConfigWatchRequest, WatchRequest},
    };
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let telemetry = ConfigWatchWireTelemetry::new();
    let machine = fixture.reserve_execution_machine().await;
    let scratch = tempfile::tempdir().unwrap();
    std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let proxy_path = scratch.path().canonicalize().unwrap().join("proxy.sock");
    let proxy = std::os::unix::net::UnixListener::bind(&proxy_path).unwrap();
    let mut bootstrap: Bootstrap =
        read_record(&mut std::fs::File::open(machine.bootstrap_path()).unwrap()).unwrap();
    let BootstrapEndpoint::Unix {
        socket_path: server_socket,
    } = bootstrap.endpoint
    else {
        panic!("local execution endpoint");
    };
    bootstrap.endpoint = BootstrapEndpoint::Unix {
        socket_path: proxy_path,
    };
    let bundle = scratch.path().join("binding");
    let mut bundle_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&bundle)
        .unwrap();
    write_record(&mut bundle_file, &bootstrap).unwrap();
    drop(bundle_file);

    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    let client = tokio::process::Command::new(binary)
        .arg("--binding-file")
        .arg(bundle.canonicalize().unwrap())
        .current_dir("/")
        .env_clear()
        .env(
            "HOME",
            &fixture
                .manager
                .configuration
                .source_bindings()
                .home_directory,
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let crate::local_runtime::session_runtime_manager::ExecutionListener::Unix(server_listener) =
        machine.listener()
    else {
        panic!("unix listener");
    };
    let server_listener = server_listener.try_clone().unwrap();
    let (live_tx, live_rx) = tokio::sync::oneshot::channel();
    let endpoint_ref = machine.clone();
    let wire_telemetry = telemetry.clone();
    let proxy_join = std::thread::spawn(move || {
        let (mut data_peer, _) = proxy.accept().unwrap();
        let mut data_server = std::os::unix::net::UnixStream::connect(&server_socket).unwrap();
        let (server_data_accepted, _) = server_listener.accept().unwrap();
        let endpoint_data = endpoint_ref.clone();
        let admit_data =
            std::thread::spawn(move || endpoint_data.admit_local_stream(server_data_accepted));
        let hello: PeerHello = read_record(&mut data_peer).unwrap();
        write_record(&mut data_server, &hello).unwrap();
        let reply: DataHelloReply = read_record(&mut data_server).unwrap();
        write_record(&mut data_peer, &reply).unwrap();
        admit_data.join().unwrap().unwrap();

        let (mut ctrl_peer, _) = proxy.accept().unwrap();
        let mut ctrl_server = std::os::unix::net::UnixStream::connect(&server_socket).unwrap();
        let (server_ctrl_accepted, _) = server_listener.accept().unwrap();
        let endpoint_ctrl = endpoint_ref.clone();
        let admit_ctrl =
            std::thread::spawn(move || endpoint_ctrl.admit_local_stream(server_ctrl_accepted));
        let hello: PeerHello = read_record(&mut ctrl_peer).unwrap();
        write_record(&mut ctrl_server, &hello).unwrap();
        let reply: ControlHelloReply = read_record(&mut ctrl_server).unwrap();
        write_record(&mut ctrl_peer, &reply).unwrap();
        admit_ctrl.join().unwrap().unwrap();
        let _ = live_tx.send(());

        let data_telemetry = wire_telemetry.clone();
        let exchange_data = std::thread::spawn(move || {
            while let Ok(wire) = read_record::<MachineRequest>(&mut data_server) {
                if let MachineRequest::Session { request, .. } = &wire {
                    match request {
                        ClientRequest::ConfigWatch(ConfigWatchRequest::Sync { .. }) => {
                            data_telemetry
                                .sync_count
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        ClientRequest::ConfigWatch(ConfigWatchRequest::Drain) => {
                            data_telemetry
                                .drain_count
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        ClientRequest::Watch(WatchRequest::Poll { .. }) => {
                            data_telemetry
                                .legacy_poll_count
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        ClientRequest::PythonSource(PythonSourceRequest::Inspect { .. }) => {
                            data_telemetry
                                .python_inspect_count
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        _ => {}
                    }
                }
                if write_record(&mut data_peer, &wire).is_err() {
                    break;
                }
                let Ok(mut reply) = read_record::<ClientReply>(&mut data_peer) else {
                    break;
                };
                match &mut reply {
                    ClientReply::ConfigWatch(ConfigWatchReply::Drained(batch))
                        if data_telemetry.take_coverage_lost_drain() =>
                    {
                        batch.changed_paths.clear();
                        batch.resync_required = true;
                        batch.coverage_lost = true;
                    }
                    ClientReply::ConfigWatch(ConfigWatchReply::Synced { complete })
                        if data_telemetry.take_incomplete_sync() =>
                    {
                        *complete = false;
                    }
                    _ => {}
                }
                if write_record(&mut data_server, &reply).is_err() {
                    break;
                }
            }
        });

        let mut ctrl_peer_rx = ctrl_peer.try_clone().unwrap();
        let mut ctrl_server_tx = ctrl_server.try_clone().unwrap();
        let ctrl_telemetry = wire_telemetry;
        let ctrl_s2c = std::thread::spawn(move || {
            while let Ok(turn) = read_record::<ControlTurn>(&mut ctrl_server) {
                if let Some(ControlRequest::CancelConfigWatch { context }) = &turn.request {
                    ctrl_telemetry
                        .cancelled_contexts
                        .lock()
                        .unwrap()
                        .push(context.clone());
                }
                if write_record(&mut ctrl_peer, &turn).is_err() {
                    break;
                }
            }
        });
        let ctrl_c2s = std::thread::spawn(move || {
            while let Ok(poll) = read_record::<ControlPoll>(&mut ctrl_peer_rx) {
                if write_record(&mut ctrl_server_tx, &poll).is_err() {
                    break;
                }
            }
        });
        let _ = exchange_data.join();
        let _ = ctrl_s2c.join();
        let _ = ctrl_c2s.join();
    });

    live_rx.await.unwrap();
    (client, telemetry, proxy_join, scratch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn config_watch_idle_with_complete_coverage_performs_zero_drains_and_polls() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        std::fs::write(fixture.workspaces[0].join("AGENTS.md"), "Initial guidance").unwrap();
        let (mut client, telemetry, proxy_join, _scratch) =
            start_proxied_execution_machine(&fixture).await;
        fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();

        let (registered, ready) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        ready.await.unwrap();

        let syncs_after_ready = telemetry.syncs();
        assert!(syncs_after_ready >= 1);
        assert_eq!(telemetry.drains(), 0);
        assert_eq!(telemetry.legacy_polls(), 0);

        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert_eq!(telemetry.drains(), 0, "idle watcher performed a drain");
        assert_eq!(
            telemetry.legacy_polls(),
            0,
            "idle watcher performed a legacy poll"
        );
        assert_eq!(
            telemetry.syncs(),
            syncs_after_ready,
            "idle watcher re-synced unnecessarily"
        );

        let mut changes = fixture.manager.configuration_changes();
        std::fs::write(fixture.workspaces[0].join("AGENTS.md"), "Updated guidance").unwrap();
        while !runtime
            .runtime_resources()
            .project_context_files()
            .iter()
            .any(|file| file.content == "Updated guidance")
        {
            changes.changed().await.unwrap();
        }
        assert!(telemetry.drains() >= 1);
        assert_eq!(telemetry.legacy_polls(), 0);

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(telemetry.cancelled_count(), 1);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        proxy_join.join().unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_skills_root_created_after_startup_becomes_visible_automatically() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        assert!(!workspace.join(".agents").exists());
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let runtime = fixture.manager.configuration_runtime(id).unwrap();
        assert_eq!(
            runtime.runtime_resources().capability().skills().packages(),
            []
        );

        let (registered, ready) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        ready.await.unwrap();

        let mut changes = fixture.manager.configuration_changes();
        let skill_dir = workspace.join(".agents/skills/late-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: late-skill\ndescription: Created after startup\n---\nBody\n",
        )
        .unwrap();
        while !runtime
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .iter()
            .any(|skill| {
                skill.name() == "late-skill" && skill.description() == "Created after startup"
            })
        {
            changes.changed().await.unwrap();
        }

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_edits_and_atomic_saves_coalesce_and_converge_two_sessions_on_one_workspace() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        let skill_dir = workspace.join(".agents/skills/burst");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: burst\ndescription: Version 0\n---\nBody\n",
        )
        .unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "Guidance 0").unwrap();

        let (mut client, telemetry, proxy_join, _scratch) =
            start_proxied_execution_machine(&fixture).await;
        fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        fixture.load(0).await.unwrap().unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition {
            session: second, ..
        } = call(
            &connection,
            1,
            Method::SessionCreate {
                settings: crate::local_runtime::session::SessionPersistentState {
                    cwd: workspace.clone(),
                    model: None,
                    session_config: None,
                    session_resources: None,
                },
                input_references: None,
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
            },
        )
        .await
        else {
            panic!("expected SessionCreate transition");
        };
        fixture.manager.load(&second.id, None).await.unwrap();

        let runtime_a = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        let runtime_b = fixture.manager.configuration_runtime(&second.id).unwrap();

        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        while telemetry.syncs() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let drains_before_burst = telemetry.drains();

        let mut changes = fixture.manager.configuration_changes();
        for version in 1..=25u32 {
            if version % 2 == 0 {
                let staged = skill_dir.join(".SKILL.md.tmp");
                std::fs::write(
                    &staged,
                    format!("---\nname: burst\ndescription: Version {version}\n---\nBody\n"),
                )
                .unwrap();
                std::fs::rename(&staged, skill_dir.join("SKILL.md")).unwrap();
            } else {
                std::fs::write(
                    skill_dir.join("SKILL.md"),
                    format!("---\nname: burst\ndescription: Version {version}\n---\nBody\n"),
                )
                .unwrap();
            }
            std::fs::write(workspace.join("AGENTS.md"), format!("Guidance {version}")).unwrap();
        }

        let converged = |runtime: &crate::runtime::driver::SessionDriver| {
            let resources = runtime.runtime_resources();
            resources
                .capability()
                .skills()
                .packages()
                .iter()
                .any(|skill| skill.description() == "Version 25")
                && resources
                    .project_context_files()
                    .iter()
                    .any(|file| file.content == "Guidance 25")
        };
        while !converged(&runtime_a) || !converged(&runtime_b) {
            changes.changed().await.unwrap();
        }
        let burst_drains = telemetry.drains() - drains_before_burst;
        assert!(
            (2..=16).contains(&burst_drains),
            "expected bounded coalesced drains for 50 rapid edits across 2 sessions, got {burst_drains}"
        );

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        proxy_join.join().unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skill_edit_preserves_managed_python_and_unrelated_workspace_caches() {
    use rustx_declarations::capabilities::source::ToolSourceId;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 2).await;
        let ws0 = fixture.workspaces[0].clone();
        let ws1 = fixture.workspaces[1].clone();

        let py_dir = ws0.join(".agents/tools/my-py");
        std::fs::create_dir_all(&py_dir).unwrap();
        std::fs::write(py_dir.join("server.py"), "VERSION = 1\n").unwrap();
        std::fs::write(py_dir.join("requirements.txt"), []).unwrap();

        let skill0 = ws0.join(".agents/skills/alpha");
        std::fs::create_dir_all(&skill0).unwrap();
        std::fs::write(
            skill0.join("SKILL.md"),
            "---\nname: alpha\ndescription: Alpha Initial\n---\nBody\n",
        )
        .unwrap();

        let skill1 = ws1.join(".agents/skills/beta");
        std::fs::create_dir_all(&skill1).unwrap();
        std::fs::write(
            skill1.join("SKILL.md"),
            "---\nname: beta\ndescription: Beta Initial\n---\nBody\n",
        )
        .unwrap();

        let (mut client, telemetry, proxy_join, _scratch) =
            start_proxied_execution_machine(&fixture).await;
        fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[1].id)
            .await
            .unwrap();
        fixture.load(0).await.unwrap().unwrap();
        fixture.load(1).await.unwrap().unwrap();

        let runtime0 = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        let py_source = ToolSourceId::ManagedPython("my-py".into());
        let py_digest = || {
            runtime0
                .runtime_resources()
                .managed_python_catalog()
                .packages()[&py_source]
                .as_ref()
                .unwrap()
                .source_digest()
                .to_owned()
        };

        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        while telemetry.syncs() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        while telemetry.python_inspects() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let ws0_settled = settled(&fixture, 0).await;
        let ws1_settled = settled(&fixture, 1).await;
        let python_inspects_before = telemetry.python_inspects();
        let python_digest_before = py_digest();

        let mut changes = fixture.manager.configuration_changes();
        std::fs::write(
            skill0.join("SKILL.md"),
            "---\nname: alpha\ndescription: Alpha Updated\n---\nBody\n",
        )
        .unwrap();
        while !runtime0
            .runtime_resources()
            .capability()
            .skills()
            .packages()
            .iter()
            .any(|skill| skill.description() == "Alpha Updated")
        {
            changes.changed().await.unwrap();
        }
        let ws0_after_skill = settled(&fixture, 0).await;
        assert_ne!(ws0_after_skill.desired, ws0_settled.desired);
        assert_eq!(
            telemetry.python_inspects(),
            python_inspects_before,
            "skill edit unnecessarily re-inspected managed Python"
        );
        assert_eq!(py_digest(), python_digest_before);
        assert_eq!(
            fixture
                .manager
                .configuration_application(&fixture.sessions[1].id)
                .unwrap()
                .desired,
            ws1_settled.desired,
            "unrelated workspace 1 was refreshed by workspace 0 edit"
        );

        std::fs::write(py_dir.join("server.py"), "VERSION = 2\n").unwrap();
        while py_digest() == python_digest_before {
            changes.changed().await.unwrap();
        }
        assert!(telemetry.python_inspects() > python_inspects_before);

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        proxy_join.join().unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_sessions_on_one_workspace_deliver_independently_and_release_on_close() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        std::fs::write(workspace.join("AGENTS.md"), "Shared v0").unwrap();

        let (mut client, telemetry, proxy_join, _scratch) =
            start_proxied_execution_machine(&fixture).await;
        let session_a = fixture.sessions[0].id.clone();
        fixture
            .manager
            .bind_existing_session_workspace(&session_a)
            .await
            .unwrap();
        fixture.load(0).await.unwrap().unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition {
            session: second, ..
        } = call(
            &connection,
            1,
            Method::SessionCreate {
                settings: crate::local_runtime::session::SessionPersistentState {
                    cwd: workspace.clone(),
                    model: None,
                    session_config: None,
                    session_resources: None,
                },
                input_references: None,
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
            },
        )
        .await
        else {
            panic!("expected SessionCreate transition");
        };
        let session_b = second.id;
        fixture.manager.load(&session_b, None).await.unwrap();

        let runtime_a = fixture.manager.configuration_runtime(&session_a).unwrap();
        let runtime_b = fixture.manager.configuration_runtime(&session_b).unwrap();

        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        while telemetry.syncs() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let has_guidance = |runtime: &crate::runtime::driver::SessionDriver, expected: &str| {
            runtime
                .runtime_resources()
                .project_context_files()
                .iter()
                .any(|file| file.content == expected)
        };

        let mut changes = fixture.manager.configuration_changes();
        std::fs::write(workspace.join("AGENTS.md"), "Shared v1").unwrap();
        while !has_guidance(&runtime_a, "Shared v1") || !has_guidance(&runtime_b, "Shared v1") {
            changes.changed().await.unwrap();
        }

        fixture
            .manager
            .sessions
            .configuration_bindings
            .lock()
            .unwrap()
            .remove(&session_a);
        while telemetry.cancelled_count() < 1 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(telemetry.cancelled_count(), 1);

        std::fs::write(workspace.join("AGENTS.md"), "Shared v2").unwrap();
        while !has_guidance(&runtime_b, "Shared v2") {
            changes.changed().await.unwrap();
        }

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(telemetry.cancelled_count(), 2);
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        proxy_join.join().unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn config_watch_disconnect_exits_promptly_without_hanging() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let id = &fixture.sessions[0].id;
        let endpoint = fixture.manager.execution_endpoint(id).unwrap();

        let (registered, ready) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_configuration_watch_resynced",
            move || {
                registered.send(()).unwrap();
            },
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        ready.await.unwrap();

        endpoint.detach_live_pair_for_test();
        assert!(endpoint.control().is_none());

        stop.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), watcher)
            .await
            .expect("watcher exited promptly after disconnect")
            .unwrap();
        let _ = client.kill().await;
        let _ = client.wait().await;
        let _ = fixture.host.drain().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coverage_lost_invalidates_complete_repairs_unchanged_plan_and_delivers_subsequent_edits_to_both_sessions()
 {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        let skill_dir = workspace.join(".agents/skills/alpha");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: alpha\ndescription: Initial\n---\nBody\n",
        )
        .unwrap();

        let (mut client, telemetry, proxy_join, _scratch) =
            start_proxied_execution_machine(&fixture).await;
        let session_a = fixture.sessions[0].id.clone();
        fixture
            .manager
            .bind_existing_session_workspace(&session_a)
            .await
            .unwrap();
        fixture.load(0).await.unwrap().unwrap();

        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let MethodResult::SessionTransition {
            session: second, ..
        } = call(
            &connection,
            1,
            Method::SessionCreate {
                settings: crate::local_runtime::session::SessionPersistentState {
                    cwd: workspace.clone(),
                    model: None,
                    session_config: None,
                    session_resources: None,
                },
                input_references: None,
                dynamic_tools: crate::app_server::protocol::DynamicTools::default(),
            },
        )
        .await
        else {
            panic!("expected SessionCreate transition");
        };
        let session_b = second.id;
        fixture.manager.load(&session_b, None).await.unwrap();

        let runtime_a = fixture.manager.configuration_runtime(&session_a).unwrap();
        let runtime_b = fixture.manager.configuration_runtime(&session_b).unwrap();

        let (init_tx, init_rx) = tokio::sync::oneshot::channel();
        {
            let hooks = fixture.manager.configuration.test_hooks.clone();
            fixture.manager.configuration.test_hooks.insert(
                "bound_configuration_watch_resynced",
                move || {
                    hooks.insert("bound_configuration_watch_resynced", move || {
                        let _ = init_tx.send(());
                    });
                },
            );
        }

        let stop = tokio_util::sync::CancellationToken::new();
        let watcher = tokio::spawn({
            let manager = fixture.manager.clone();
            let stop = stop.clone();
            async move { manager.run_bound_source_watch(stop).await }
        });
        init_rx.await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let syncs_before = telemetry.syncs();
        assert!(syncs_before >= 2);

        let (recovery_tx, recovery_rx) = tokio::sync::oneshot::channel();
        fixture.manager.configuration.test_hooks.insert(
            "bound_source_recovery_due",
            move || {
                let _ = recovery_tx.send(());
            },
        );

        telemetry.arm_coverage_lost_drains(2);
        telemetry.arm_incomplete_syncs(2);

        let has_skill_desc = |runtime: &crate::runtime::driver::SessionDriver,
                              expected: &str| {
            runtime
                .runtime_resources()
                .capability()
                .skills()
                .packages()
                .iter()
                .any(|skill| skill.name() == "alpha" && skill.description() == expected)
        };

        let mut changes = fixture.manager.configuration_changes();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: alpha\ndescription: During Loss\n---\nBody\n",
        )
        .unwrap();

        while telemetry.syncs() < syncs_before + 2 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        while !has_skill_desc(&runtime_a, "During Loss")
            || !has_skill_desc(&runtime_b, "During Loss")
        {
            changes.changed().await.unwrap();
        }

        tokio::time::timeout(std::time::Duration::from_secs(12), recovery_rx)
            .await
            .expect("recovery timer fired for incomplete coverage")
            .unwrap();
        let recovery_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while telemetry.syncs() < syncs_before + 4 {
            assert!(
                tokio::time::Instant::now() < recovery_deadline,
                "timed out waiting for recovery timer repair Syncs; got {} syncs (before={syncs_before})",
                telemetry.syncs()
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let syncs_after_repair = telemetry.syncs();

        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: alpha\ndescription: After Repair\n---\nBody\n",
        )
        .unwrap();
        let edit_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !has_skill_desc(&runtime_a, "After Repair")
            || !has_skill_desc(&runtime_b, "After Repair")
        {
            tokio::time::timeout_at(edit_deadline, changes.changed())
                .await
                .expect("subsequent edit reached both sessions promptly after repair")
                .unwrap();
        }
        assert_eq!(
            telemetry.syncs(),
            syncs_after_repair,
            "complete coverage should not trigger extra Syncs after repair"
        );

        stop.cancel();
        watcher.await.unwrap();
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert!(client.wait().await.unwrap().success());
        proxy_join.join().unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_oauth_remote_callback_is_bound_to_one_connection_and_workspace_authority() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::mcp_oauth::{Grant, OauthAction as Action, OauthResult as Outcome};
    use std::os::unix::fs::PermissionsExt;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture.manager.mcp_home();
        for dir in [home.to_path_buf(), home.join("rustx")] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (url, _) = crate::mcp_oauth::tests::provider().await;
        let grant = uuid::Uuid::new_v4().to_string();
        let request = |action| Method::McpOauth {
            id: crate::runtime::identity::McpServerId::new("docs"),
            target: SourceTarget::User,
            url: url.clone(),
            grant: grant.clone(),
            action,
        };
        let owner = AppServerConnection::new(fixture.host.clone());
        let other = AppServerConnection::new(fixture.host.clone());
        initialize(&owner).await;
        initialize(&other).await;
        let MethodResult::McpOauth {
            result: Outcome::Login { flow, url: login },
        } = call(
            &owner,
            1,
            request(Action::Begin {
                client_id: None,
                scopes: vec![],
            }),
        )
        .await
        else {
            panic!("begin")
        };
        let login = url::Url::parse(&login).unwrap();
        let fields: std::collections::HashMap<_, _> = login.query_pairs().collect();
        let redirect = request(Action::Redirect {
            flow: flow.clone(),
            redirect: format!(
                "{}?code=auth-code&state={}",
                fields["redirect_uri"], fields["state"]
            ),
        });
        assert!(matches!(
            call(&other, 1, redirect.clone()).await,
            MethodResult::McpOauth {
                result: Outcome::Expired
            }
        ));
        let (finished, received) = tokio::join!(
            call(&owner, 2, request(Action::Finish { flow })),
            call(&owner, 3, redirect)
        );
        assert!(matches!(
            received,
            MethodResult::McpOauth {
                result: Outcome::Received
            }
        ));
        assert!(matches!(
            finished,
            MethodResult::McpOauth {
                result: Outcome::Connected
            }
        ));
        owner.close();
        assert!(matches!(
            call(&other, 2, request(Action::Status)).await,
            MethodResult::McpOauth {
                result: Outcome::Connected
            }
        ));
        let mut targets = vec![];
        for path in &fixture.workspaces {
            let registration = fixture.manager.require_registered_workspace(path).unwrap();
            let scope = fixture
                .manager
                .workspace_observation(registration.id)
                .await
                .unwrap();
            let endpoint = scope.endpoint().unwrap();
            let target = Grant::new(home, "docs", &url, &grant, Some(&endpoint)).unwrap();
            assert_eq!(target.token().await, Err(Outcome::Disconnected));
            targets.push(target);
        }
        crate::mcp_oauth::tests::authorize(&targets[0], true).await;
        assert_eq!(targets[1].token().await, Err(Outcome::Disconnected));
        assert!(matches!(
            call(&other, 3, request(Action::Disconnect)).await,
            MethodResult::McpOauth {
                result: Outcome::Disconnected
            }
        ));
        assert!(targets[0].token().await.is_ok());
        other.close();
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_oauth_edit_publishes_during_an_unrelated_refresh_on_the_same_stripe() {
    use crate::local_runtime::configuration::settings::{McpWrite, SourceMutation, SourceTarget};
    use crate::mcp_oauth::{
        Grant,
        tests::{authorize, gated_refresh, provider},
    };
    use crate::runtime::identity::McpServerId;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let manager = &fixture.manager;
        let home = manager.mcp_home();
        let (url, _) = provider().await;
        let grant = uuid::Uuid::new_v4().to_string();
        let account = Grant::new(home, "docs", &url, &grant, None).unwrap();
        let target = SourceTarget::User;
        let edit = |authored| SourceMutation::Mcp {
            id: McpServerId::new("docs"),
            authored,
        };
        let before = manager.source_settings(&target).await.unwrap();
        manager
            .write_source_settings(
                &target,
                before.user_mcp.revision,
                edit(Some(McpWrite {
                    bearer_token: None,
                    definition: serde_json::from_value(serde_json::json!({
                        "url": url, "auth": {"kind":"oauth","grant":grant}
                    }))
                    .unwrap(),
                    retained_env: vec![],
                    retained_headers: vec![],
                })),
            )
            .await
            .unwrap();
        let revision = manager
            .source_settings(&target)
            .await
            .unwrap()
            .user_mcp
            .revision;
        authorize(&account, true).await;
        let (_, release, refresh) = gated_refresh(home, &account).await;
        let publication = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            manager
                .write_source_settings(&target, revision, edit(None))
                .await
                .unwrap();
            let observed = manager.source_settings(&target).await.unwrap();
            assert!(
                !observed
                    .user_mcp
                    .authored
                    .unwrap_or_default()
                    .contains_key(&McpServerId::new("docs"))
            );
            let _ = manager
                .applications
                .lock()
                .view(&target.application_scope());
        })
        .await;
        release.notify_one();
        publication.unwrap();
        assert_eq!(refresh.await.unwrap().unwrap(), "access-next");
        assert_eq!(
            account.token().await,
            Err(crate::mcp_oauth::OauthResult::Disconnected)
        );
        fixture.close().await;
    }))
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn python_workbench_is_bound_to_the_live_workspace_and_saved_revision() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::{
        connection::AppServerConnection,
        protocol::{Method, MethodResult},
    };
    use crate::local_runtime::configuration::settings::SourceTarget;
    use rustx_execution_protocol::{
        mcp::PythonSourceScope,
        python::{PythonAction as Action, PythonOutcome as Outcome},
    };
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        let endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let request = |action| Method::PythonWorkbench {
            target: SourceTarget::Workspace {
                directory: workspace.clone(),
            },
            scope: PythonSourceScope::Workspace,
            execution_session: Some(fixture.sessions[0].id.clone()),
            name: "sales".to_owned(),
            action,
        };
        let files = std::collections::BTreeMap::from([
            (
                "server.py".to_owned(),
                "from fastmcp import FastMCP\nmcp = FastMCP('sales')\n".to_owned(),
            ),
            ("requirements.txt".to_owned(), String::new()),
        ]);
        let MethodResult::PythonWorkbench {
            result:
                Outcome::Package {
                    revision,
                    files: stored,
                },
        } = call(
            &connection,
            1,
            request(Action::Save {
                files: files.clone(),
                revision: None,
            }),
        )
        .await
        else {
            panic!("save failed")
        };
        assert_eq!(stored, files);
        let MethodResult::PythonWorkbench { result } =
            call(&connection, 2, request(Action::Read)).await
        else {
            panic!("read failed")
        };
        assert_eq!(
            result,
            Outcome::Package {
                files,
                revision: revision.clone()
            }
        );
        let source = workspace.join(".agents/tools/sales/server.py");
        std::fs::write(&source, "raise RuntimeError('must not execute')").unwrap();
        for (id, action) in [
            (
                3,
                Action::Inspect {
                    revision: revision.clone(),
                    token: "test".into(),
                },
            ),
            (4, Action::Delete { revision }),
        ] {
            let MethodResult::PythonWorkbench {
                result: Outcome::Error { message },
            } = call(&connection, id, request(action)).await
            else {
                panic!("stale action accepted")
            };
            assert!(message.contains("changed"), "{message}");
        }
        assert!(source.exists());
        endpoint.settle().await.unwrap();
        fixture.close().await;
    }))
    .await;
}
