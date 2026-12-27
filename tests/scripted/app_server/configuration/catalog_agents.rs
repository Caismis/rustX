#![allow(clippy::large_futures)]
use super::*;

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue459_new_inherited_agent_does_not_hold_back_catalog_publication() {
    use super::super::protocol::{attach, call, initialize};
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::Method;
    use crate::model::catalog::ModelRef;
    use crate::model::session::SessionModelConfig;
    use crate::runtime::conversation_runtime::InboundAdmissionError;
    use serde_json::json;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(Some("review"), 1).await;
        let id = fixture.sessions[0].id.clone();
        issue459_reviewer_sources(&fixture);
        issue459_global_review(&fixture);
        let connection = AppServerConnection::new(fixture.host.clone());
        initialize(&connection).await;
        let target = attach(&connection, &fixture, 0).await;
        fixture.manager.load(&id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        let host = fixture.manager.configuration_host(&id).unwrap();
        let (client, _) = host
            .attach_read_only(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
            .unwrap();
        let model = |id: &str| SessionModelConfig::of(ModelRef::parse(id).unwrap());
        assert_eq!(runtime.model_view().configured, model("local/a"));
        let retained = || {
            fixture
                .manager
                .sessions
                .configuration_bindings
                .lock()
                .unwrap()[&id]
                .clone()
        };
        let before = runtime.runtime_resources();
        let old = before.configuration().unwrap().clone();
        assert!(old.config.agent.agents.is_empty() && old.config.agent.workflows.is_empty());
        let selected = runtime.model_view();
        let binding =
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &runtime,
            )
            .unwrap()
            .adopted_binding;
        let probe = fixture
            .manager
            .probe(&fixture.sessions[0].active_conversation_id);

        probe.before_configuration_prepare.arm();
        issue459_edit(&fixture, |document| {
            issue459_replace_a_with_c(document);
            issue459_admit_reviewer(document);
        })
        .await;
        probe.before_configuration_prepare.entered().await;

        let application = fixture.manager.configuration_application(&id).unwrap();
        let published_revision = application.desired.input_revision.clone().unwrap();
        assert_eq!(
            application.units[&ApplyUnit::Provider],
            UnitApplication::Applied,
            "{application:?}"
        );
        assert_eq!(
            application.units[&ApplyUnit::Capabilities],
            UnitApplication::Preparing,
            "{application:?}"
        );
        assert!(
            application
                .units
                .values()
                .all(|unit| *unit != UnitApplication::Ready)
        );
        assert_eq!(issue459_model_refs(&runtime), ["local/b", "local/c"]);
        let catalog =
            super::super::protocol::read_native_catalog_result(client.model_catalog().unwrap());
        assert_eq!(catalog, runtime.model_catalog());
        let served = super::super::protocol::read_catalog_result(
            call(
                &connection,
                100,
                Method::ModelCatalog {
                    target: target.clone(),
                },
            )
            .await,
        );
        assert_eq!(served, catalog);
        let view = runtime.model_view();
        assert_eq!(view.configured, model("local/a"));
        assert!(view.unavailable.as_deref().unwrap().contains("local/a"));
        assert_eq!(view.effective, selected.effective);
        let published = runtime.runtime_resources();
        assert!(Arc::ptr_eq(before.capability(), published.capability()));
        let new = published.configuration().unwrap().clone();
        assert!(new.config.agent.agents.is_empty() && new.config.agent.workflows.is_empty());
        assert_eq!(new.authored.source_revisions, old.authored.source_revisions);
        assert_eq!(
            new.authored.component_revisions[&ApplyUnit::Provider],
            published_revision
        );
        assert_eq!(
            new.authored
                .component_revisions
                .get(&ApplyUnit::Capabilities),
            old.authored
                .component_revisions
                .get(&ApplyUnit::Capabilities)
        );
        assert_eq!(
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &runtime
            )
            .unwrap()
            .adopted_binding,
            binding + 1
        );
        let binding_now = retained();
        assert_eq!(binding_now.binding_revision, binding + 1);
        assert_eq!(
            binding_now.config().agent.agents,
            [] as [crate::runtime::subagent::catalog::SubagentName; 0]
        );
        assert_eq!(binding_now.source_revisions, old.authored.source_revisions);
        assert!(matches!(
            runtime.submit_inbound(issue459_text("refused")).await,
            Err(InboundAdmissionError::ModelUnavailable { .. })
        ));

        probe.before_configuration_prepare.release();
        let application = applied(&fixture, 0).await;
        assert_eq!(
            application.units[&ApplyUnit::Provider],
            UnitApplication::Applied
        );
        assert_eq!(
            application.units[&ApplyUnit::Capabilities],
            UnitApplication::Applied,
            "{application:?}"
        );
        let committed = runtime.runtime_resources().configuration().unwrap().clone();
        assert_eq!(
            committed
                .config
                .agent
                .agents
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["reviewer"]
        );
        assert_eq!(runtime.model_view().configured, model("local/a"));
        assert!(runtime.model_view().unavailable.is_some());
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );

        assert!(matches!(
            call(
                &connection,
                101,
                Method::ModelSet {
                    recover_unavailable_auxiliary: None,
                    target: target.clone(),
                    config: Box::new(model("local/c"))
                },
            )
            .await,
            crate::app_server::protocol::MethodResult::ModelSet { .. }
        ));
        let view = super::super::protocol::read_model_result(
            &connection,
            &target,
            call(
                &connection,
                10_101,
                Method::ModelGet {
                    target: target.clone(),
                },
            )
            .await,
        )
        .await;
        assert!(view.unavailable.is_none());
        let effective = view.effective.as_ref().unwrap();
        assert_eq!(effective.model.to_string(), "local/c");
        assert_eq!(effective.profile.as_ref().unwrap().as_str(), "steady");
        applied(&fixture, 0).await;
        assert_eq!(runtime.model_view(), *view);
        assert_eq!(retained().session_model(), &model("local/c"));

        let mut settlement = SettlementReceiptWait::capture(&runtime);
        runtime.submit_inbound(issue459_text("on c")).await.unwrap();
        fixture.gates[0].wait_entered().await;
        fixture.gates[0].release();
        settlement.wait().await;
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        runtime
            .submit_inbound(issue459_text("after selection"))
            .await
            .unwrap();
        settlement.wait().await;
        let bodies = fixture
            .provider
            .request_bodies()
            .iter()
            .map(|body| serde_json::from_str::<serde_json::Value>(body).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            (
                &bodies[0]["model"],
                &bodies[0]["temperature"],
                &bodies[0]["seed"]
            ),
            (&json!("c"), &json!(0.25), &json!(7))
        );
        let tools = issue459_tool_names(&bodies[0]);
        assert!(
            tools.iter().any(|tool| tool == "review")
                && tools.iter().any(|tool| tool == "subagent"),
            "{tools:?}"
        );
        let child = bodies
            .iter()
            .find(|body| {
                issue459_tool_names(body)
                    .iter()
                    .any(|tool| tool == "workflow_output")
            })
            .expect("reviewer child request");
        assert_eq!(
            (&child["model"], &child["temperature"], &child["seed"]),
            (&json!("c"), &json!(0.25), &json!(7))
        );
        assert!(child.to_string().contains("issue459 reviewer"));
        assert!(bodies.iter().all(|body| body["model"] == json!("c")));
        drop(client);
        fixture.close().await;
    }))
    .await;
}

fn issue459_bodies_from(fixture: &Fixture, from: usize) -> Vec<serde_json::Value> {
    fixture.provider.request_bodies()[from..]
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect()
}

fn issue459_child(bodies: &[serde_json::Value]) -> &serde_json::Value {
    let children: Vec<_> = bodies
        .iter()
        .filter(|body| {
            issue459_tool_names(body)
                .iter()
                .any(|tool| tool == "workflow_output")
        })
        .collect();
    assert_eq!(children.len(), 1, "{bodies:?}");
    children[0]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Issue459AgentEdit {
    Definition,
    Selection,
    CatalogEntry,
}

#[allow(clippy::too_many_lines)]
async fn issue459_explicit_agent_edit(edit: Issue459AgentEdit) {
    use crate::model::catalog::ModelRef;
    use crate::model::session::SessionModelConfig;
    use serde_json::json;
    let fixture = Fixture::with_tool(Some("review")).await;
    let id = fixture.sessions[0].id.clone();
    issue459_reviewer_sources(&fixture);
    issue459_write_reviewer(&fixture, "issue459 reviewer", Some("local/b"));
    std::fs::write(
        fixture.workspaces[0].join("rustx.toml"),
        "[agent]\nworkflows=['review']\n",
    )
    .unwrap();
    fixture.manager.load(&id, None).await.unwrap();
    let runtime = fixture.manager.configuration_runtime(&id).unwrap();
    let model = |id: &str| SessionModelConfig::of(ModelRef::parse(id).unwrap());
    let before = runtime.runtime_resources();
    fixture.gates[0].release();
    let attempt = |text: &'static str| {
        let runtime = runtime.clone();
        let fixture = &fixture;
        let from = fixture.provider.request_bodies().len();
        async move {
            let mut settlement = SettlementReceiptWait::capture(&runtime);
            runtime.submit_inbound(issue459_text(text)).await.unwrap();
            settlement.wait().await;
            issue459_bodies_from(fixture, from)
        }
    };

    match edit {
        Issue459AgentEdit::Definition => {
            issue459_write_reviewer(&fixture, "issue459 reviewer v2", Some("local/b"));
        }
        Issue459AgentEdit::Selection => {
            issue459_write_reviewer(&fixture, "issue459 reviewer", Some("local/c"));
        }
        Issue459AgentEdit::CatalogEntry => {}
    }
    issue459_edit(&fixture, |document| {
        issue459_replace_a_with_c(document);
        if edit == Issue459AgentEdit::CatalogEntry {
            document["models"]["local/b"]
                .as_table_mut()
                .unwrap()
                .insert("request_params".into(), "{\"temperature\":0.75}".into());
        }
    })
    .await;
    let application = applied(&fixture, 0).await;
    assert!(
        application
            .units
            .values()
            .all(|unit| *unit == UnitApplication::Applied),
        "{application:?}"
    );
    assert!(!Arc::ptr_eq(
        before.capability(),
        runtime.runtime_resources().capability()
    ));
    assert_eq!(issue459_model_refs(&runtime), ["local/b", "local/c"]);
    let view = runtime.model_view();
    assert_eq!(view.configured, model("local/a"));
    assert!(view.unavailable.as_deref().unwrap().contains("local/a"));
    assert_eq!(
        fixture.provider.request_bodies(),
        [] as [std::string::String; 0]
    );

    fixture
        .manager
        .set_model(&id, model("local/c"))
        .await
        .unwrap();
    applied(&fixture, 0).await;
    assert_eq!(runtime.model_view().configured, model("local/c"));
    let bodies = attempt("after selection").await;
    assert!(bodies.iter().any(|body| body["model"] == json!("c")));
    let child = issue459_child(&bodies);
    match edit {
        Issue459AgentEdit::Definition => {
            assert_eq!(child["model"], json!("b"));
            assert!(child.to_string().contains("issue459 reviewer v2"));
        }
        Issue459AgentEdit::Selection => assert_eq!(
            (&child["model"], &child["temperature"], &child["seed"]),
            (&json!("c"), &json!(0.25), &json!(7))
        ),
        Issue459AgentEdit::CatalogEntry => assert_eq!(
            (&child["model"], &child["temperature"]),
            (&json!("b"), &json!(0.75))
        ),
    }
    fixture.close().await;
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue459_admitted_child_stays_frozen_across_mixed_agent_publication() {
    use crate::model::catalog::ModelRef;
    use crate::model::session::SessionModelConfig;
    use crate::runtime::conversation_runtime::InboundAdmissionError;
    use serde_json::json;
    Box::pin(bounded(async {
        let fixture = Fixture::with_tool(Some("review")).await;
        let id = fixture.sessions[0].id.clone();
        issue459_reviewer_sources(&fixture);
        std::fs::write(
            fixture.workspaces[0].join("rustx.toml"),
            "[agent]\nworkflows=['review']\n",
        )
        .unwrap();
        fixture.manager.load(&id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        let model = |id: &str| SessionModelConfig::of(ModelRef::parse(id).unwrap());
        let before = runtime.runtime_resources();

        fixture.gates[1].release();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        runtime
            .submit_inbound(issue459_text("request-B frozen"))
            .await
            .unwrap();
        fixture.gates[0].wait_entered().await;

        issue459_write_reviewer(&fixture, "issue459 reviewer v2", None);
        issue459_edit(&fixture, |document| {
            issue459_replace_a_with_c(document);
            document["agent"]
                .as_table_mut()
                .unwrap()
                .insert("agents".into(), vec![toml::Value::from("reviewer")].into());
        })
        .await;
        let application = settled(&fixture, 0).await;
        assert_eq!(
            application.units[&ApplyUnit::Provider],
            UnitApplication::Applied,
            "{application:?}"
        );
        assert_eq!(
            application.units[&ApplyUnit::Capabilities],
            UnitApplication::Ready,
            "the Agent change waits for the admitted Attempt"
        );
        assert_eq!(issue459_model_refs(&runtime), ["local/b", "local/c"]);
        assert!(runtime.model_view().unavailable.is_some());
        assert!(Arc::ptr_eq(
            before.capability(),
            runtime.runtime_resources().capability()
        ));

        fixture.gates[0].release();
        settlement.wait().await;
        let bodies = issue459_bodies_from(&fixture, 0);
        assert!(
            bodies.iter().all(|body| body["model"] == json!("a")),
            "{bodies:?}"
        );
        let child = issue459_child(&bodies);
        assert!(child.to_string().contains("issue459 reviewer"));
        assert!(!child.to_string().contains("issue459 reviewer v2"));
        let roots: Vec<_> = bodies
            .iter()
            .filter(|body| body.to_string().contains("request-B frozen"))
            .collect();
        assert_eq!(roots.len(), 2, "proposal and continuation");
        for root in roots {
            let tools = issue459_tool_names(root);
            assert!(tools.contains(&"review".to_owned()), "{tools:?}");
            assert!(!tools.contains(&"subagent".to_owned()), "{tools:?}");
        }

        applied(&fixture, 0).await;
        assert!(matches!(
            runtime
                .submit_inbound(issue459_text("request-B refused"))
                .await,
            Err(InboundAdmissionError::ModelUnavailable { .. })
        ));
        fixture
            .manager
            .set_model(&id, model("local/c"))
            .await
            .unwrap();
        applied(&fixture, 0).await;
        let from = fixture.provider.request_bodies().len();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        runtime
            .submit_inbound(issue459_text("request-B on c"))
            .await
            .unwrap();
        settlement.wait().await;
        let bodies = issue459_bodies_from(&fixture, from);
        assert!(
            bodies.iter().all(|body| body["model"] == json!("c")),
            "{bodies:?}"
        );
        let child = issue459_child(&bodies);
        assert_eq!(
            (&child["temperature"], &child["seed"]),
            (&json!(0.25), &json!(7))
        );
        assert!(child.to_string().contains("issue459 reviewer v2"));
        assert!(
            bodies
                .iter()
                .all(|body| !issue459_tool_names(body).contains(&"subagent".to_owned()))
        );
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue459_agent_definition_change_commits_with_its_capability_closure() {
    Box::pin(bounded(issue459_explicit_agent_edit(
        Issue459AgentEdit::Definition,
    )))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue459_agent_selection_change_commits_with_its_capability_closure() {
    Box::pin(bounded(issue459_explicit_agent_edit(
        Issue459AgentEdit::Selection,
    )))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue459_catalog_changing_an_agent_invocation_commits_its_closure() {
    Box::pin(bounded(issue459_explicit_agent_edit(
        Issue459AgentEdit::CatalogEntry,
    )))
    .await;
}

fn issue462_offered_controls(fixture: &Fixture, from: usize) -> Vec<(Vec<String>, String)> {
    fixture.provider.request_bodies()[from..]
        .iter()
        .map(|body| {
            let request: serde_json::Value = serde_json::from_str(body).unwrap();
            let tools = request["tools"].as_array().cloned().unwrap_or_default();
            let names = tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str())
                .filter(|name| crate::tools::native::AGENT_CONTROL_TOOL_NAMES.contains(name))
                .map(str::to_owned)
                .collect();
            let routing = tools
                .iter()
                .find(|tool| tool["function"]["name"] == "subagent")
                .map_or_else(String::new, |tool| {
                    tool["function"]["description"].as_str().unwrap().to_owned()
                });
            (names, routing)
        })
        .collect()
}

async fn issue462_admit(fixture: &Fixture, agents: &[&str]) -> ConfigurationApplication {
    let agents: Vec<toml::Value> = agents.iter().map(|name| toml::Value::from(*name)).collect();
    issue459_edit(fixture, move |document| {
        document["agent"]
            .as_table_mut()
            .unwrap()
            .insert("agents".into(), agents.into());
    })
    .await;
    settled(fixture, 0).await
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue462_agent_control_group_follows_one_admitted_generation() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    Box::pin(bounded(async {
        let fixture = Fixture::with_tool(Some("read")).await;
        let id = fixture.sessions[0].id.clone();
        let agents = fixture.workspaces[0].join(".agents/agents");
        std::fs::create_dir_all(&agents).unwrap();
        for (name, description) in [("reviewer", "Review code"), ("explorer", "Explore code")] {
            std::fs::write(
                agents.join(format!("{name}.toml")),
                format!("description='{description}'\ninstructions='Act as {name}'\n"),
            )
            .unwrap();
        }
        let user = fixture
            .manager
            .source_settings(&SourceTarget::User)
            .await
            .unwrap()
            .user
            .path;
        let mut document: toml::Value =
            toml::from_str(&std::fs::read_to_string(&user).unwrap()).unwrap();
        document["agent"]
            .as_table_mut()
            .unwrap()
            .insert("agents".into(), vec![toml::Value::from("reviewer")].into());
        std::fs::write(&user, toml::to_string(&document).unwrap()).unwrap();
        fixture.manager.load(&id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&id).unwrap();
        let five = |names: &[String]| {
            let mut sorted = names.to_vec();
            sorted.sort();
            let mut expected = crate::tools::native::AGENT_CONTROL_TOOL_NAMES.to_vec();
            expected.sort_unstable();
            sorted == expected
        };

        runtime
            .submit_inbound(input("request-B held"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let admitted =
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &runtime,
            )
            .unwrap()
            .admitted_attempt
            .unwrap();
        let replacement = issue462_admit(&fixture, &["explorer"]).await;
        assert_eq!(
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &runtime
            )
            .unwrap()
            .admitted_attempt
            .unwrap(),
            admitted
        );
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[1].release();
        settlement.wait().await;
        runtime.wait_for_configuration_admissions().await;
        let held = issue462_offered_controls(&fixture, 0);
        assert_eq!(held.len(), 2, "the held Attempt made a second request");
        for (names, routing) in held {
            assert!(five(&names), "exactly once each: {names:?}");
            assert!(routing.contains("- reviewer: Review code"), "{routing}");
            assert!(!routing.contains("explorer"), "{routing}");
        }
        drop(replacement);
        applied(&fixture, 0).await;
        fixture.gates[0].release();
        let attempt = |text: &'static str| {
            let runtime = runtime.clone();
            async move {
                let mut done = SettlementReceiptWait::capture(&runtime);
                runtime.submit_inbound(input(text)).await.unwrap();
                done.wait().await;
                runtime.wait_for_configuration_admissions().await;
            }
        };
        let from = fixture.provider.request_bodies().len();
        attempt("request-A explorer").await;
        let offered = issue462_offered_controls(&fixture, from);
        assert_ne!(
            offered,
            [] as [(std::vec::Vec<std::string::String>, std::string::String); 0]
        );
        for (names, routing) in offered {
            assert!(five(&names), "exactly once each: {names:?}");
            assert!(routing.contains("- explorer: Explore code"), "{routing}");
            assert!(!routing.contains("reviewer"), "{routing}");
        }

        let tools = runtime
            .runtime_resources()
            .capability()
            .tool_registry()
            .clone();
        fixture
            .manager
            .probe(&fixture.sessions[0].active_conversation_id)
            .fail_configuration_once
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let failed = issue462_admit(&fixture, &["reviewer"]).await;
        assert!(
            matches!(
                failed.units[&ApplyUnit::Capabilities],
                UnitApplication::Failed { .. }
            ),
            "{failed:?}"
        );
        assert!(Arc::ptr_eq(
            &tools,
            runtime.runtime_resources().capability().tool_registry()
        ));
        let from = fixture.provider.request_bodies().len();
        attempt("request-A after failed preparation").await;
        for (names, routing) in issue462_offered_controls(&fixture, from) {
            assert!(five(&names), "{names:?}");
            assert!(routing.contains("- explorer: Explore code"), "{routing}");
        }

        issue462_admit(&fixture, &["missing"]).await;
        applied(&fixture, 0).await;
        let from = fixture.provider.request_bodies().len();
        attempt("request-A missing role").await;
        let offered = issue462_offered_controls(&fixture, from);
        assert_ne!(offered, [] as [(Vec<String>, String); 0]);
        for (names, routing) in offered {
            assert!(names.is_empty(), "{names:?}");
            assert!(!routing.contains("explorer"), "{routing}");
        }

        issue462_admit(&fixture, &[]).await;
        applied(&fixture, 0).await;
        let from = fixture.provider.request_bodies().len();
        attempt("request-A zero").await;
        let offered = issue462_offered_controls(&fixture, from);
        assert_ne!(
            offered,
            [] as [(std::vec::Vec<std::string::String>, std::string::String); 0]
        );
        assert!(
            offered.iter().all(|(names, _)| names.is_empty()),
            "{offered:?}"
        );

        issue462_admit(&fixture, &["reviewer"]).await;
        applied(&fixture, 0).await;
        let from = fixture.provider.request_bodies().len();
        attempt("request-A reviewer").await;
        let offered = issue462_offered_controls(&fixture, from);
        assert_ne!(offered, [] as [(Vec<String>, String); 0]);
        assert!(offered.iter().all(|(names, _)| names.is_empty()));
        let effective =
            crate::local_runtime::configuration::settings::EffectiveConfiguration::adopted(
                &runtime,
            )
            .unwrap();
        let inspection = effective.resources.main.unwrap();
        let declared = inspection.declared_direct.unwrap();
        for name in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            assert_eq!(
                inspection.routes.native[name].direct,
                crate::capabilities::selection::RouteStatus::Allowed
            );
            assert!(!declared.iter().any(|tool| tool == name));
        }
        fixture.close().await;
    }))
    .await;
}
