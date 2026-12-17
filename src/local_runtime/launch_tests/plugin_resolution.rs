use super::Fixture;
use crate::local_runtime::{
    authoring::RuntimeLayer,
    configuration::{ProspectiveSessionConfig, SessionConfigInput},
    plugin_resources::PluginBindingState,
    session::SessionPersistentState,
    session_controller::SessionController,
    session_inputs::{
        SessionAuthoredInputs, SessionConfigContent, SessionPluginOverride, SessionResources,
    },
};
use crate::plugins::{
    PluginBindingKey, PluginDiagnosticCode, PluginRef, PluginRelease, PluginSourceScope,
    force_local_plugin_refresh,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

fn key(name: &str) -> PluginBindingKey {
    PluginBindingKey::try_from(name.to_owned()).unwrap()
}

fn install(agents: &Path, slot: &str, name: &str, version: &str, component: &str) {
    let root = agents.join("plugins").join(slot);
    fs::create_dir_all(root.join("skills").join(component)).unwrap();
    let manifest = json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", "name":name, "version":version});
    fs::write(
        root.join("plugin.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("skills").join(component).join("SKILL.md"),
        format!("---\nname: {component}\ndescription: {component}\n---\nbody\n"),
    )
    .unwrap();
}

fn configuration(fixture: &Fixture, packages: serde_json::Value) {
    fixture.user(json!({"agent":{"model":{"model":"host/one"}}, "plugin_packages":packages}));
}

fn effective(config: &ProspectiveSessionConfig) -> Vec<(PluginRef, Vec<String>)> {
    config
        .plugin_bindings
        .enabled()
        .map(|plugin| {
            (
                plugin.provenance.reference.clone(),
                plugin
                    .descriptor
                    .skills
                    .iter()
                    .map(|skill| skill.frontmatter.name.clone())
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn plug641_p1_workspace_shadows_whole_package_only_in_its_workspace() {
    let fixture = Fixture::new();
    let (manager, workspace) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    let workspace_agents = workspace.cwd.join(".agents");
    let other = fixture.root.path().join("other");
    fs::create_dir(&other).unwrap();
    install(&user_agents, "cad", "cad", "release-3", "global");
    install(&workspace_agents, "cad", "cad", "release-3", "local");
    configuration(&fixture, json!({"cad":{"enabled":true}}));
    fixture.project(json!({"plugin_packages":{"cad":{"enabled":true}}}));
    let local = manager.resolve_session(&workspace).unwrap();
    let global = manager
        .resolve_session(&SessionConfigInput::new(other))
        .unwrap();
    assert_eq!(effective(&local)[0].1, ["local"]);
    assert_eq!(effective(&global)[0].1, ["global"]);
    assert_eq!(
        effective(&local)[0].0.source.scope,
        PluginSourceScope::Workspace
    );
    assert_eq!(
        effective(&global)[0].0.source.scope,
        PluginSourceScope::User
    );
    assert_eq!(
        local.plugin_bindings.bindings[&key("cad")].shadowed.len(),
        1
    );
    assert_eq!(local.plugin_catalogs.user.installations.len(), 1);
    assert_eq!(
        local
            .plugin_catalogs
            .workspace
            .as_ref()
            .unwrap()
            .installations
            .len(),
        1
    );
    fixture.project(json!({}));
    assert_eq!(
        effective(&manager.resolve_session(&workspace).unwrap()),
        effective(&global)
    );

    fixture.project(json!({"plugin_packages":{"cad":{"enabled":true,"reference":{"scope":"workspace","binding":"missing"}}}}));
    let unavailable = manager.resolve_session(&workspace).unwrap();
    assert_eq!(unavailable.plugin_bindings.enabled().count(), 0);
    assert!(matches!(
        unavailable.plugin_bindings.bindings[&key("cad")].state,
        PluginBindingState::Unavailable
    ));
}

#[test]
fn plug641_p1_session_disable_remove_pin_and_invalid_winner() {
    let fixture = Fixture::new();
    let (manager, mut input) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    let workspace_agents = input.cwd.join(".agents");
    install(&user_agents, "cad", "cad", "first", "global");
    install(&workspace_agents, "cad", "cad", "other", "local");
    configuration(&fixture, json!({"cad":{"enabled":true}}));
    fixture.project(json!({"plugin_packages":{"cad":{"enabled":true}}}));
    let inherited = manager.resolve_session(&input).unwrap();
    let pin = inherited.plugin_catalogs.user.installations[&key("cad")]
        .reference
        .clone()
        .unwrap();
    let choice = |choice| {
        Some(SessionResources {
            plugins: BTreeMap::from([(key("cad"), choice)]),
            ..SessionResources::default()
        })
    };
    input.authoring.session_resources = choice(SessionPluginOverride::Disabled);
    let disabled = manager.resolve_session(&input).unwrap();
    assert!(matches!(
        disabled.plugin_bindings.bindings[&key("cad")].state,
        PluginBindingState::Disabled
    ));
    assert_eq!(
        disabled.plugin_bindings.bindings[&key("cad")]
            .shadowed
            .len(),
        2
    );
    input
        .authoring
        .session_resources
        .as_mut()
        .unwrap()
        .plugins
        .remove(&key("cad"));
    assert_eq!(
        effective(&manager.resolve_session(&input).unwrap())[0].1,
        ["local"]
    );
    input.authoring.session_resources = choice(SessionPluginOverride::Bind((&pin).into()));
    assert_eq!(
        effective(&manager.resolve_session(&input).unwrap())[0].0,
        pin
    );
    let token = force_local_plugin_refresh(&user_agents, &pin, None).unwrap();
    let reloaded = effective(&manager.resolve_session(&input).unwrap());
    assert_eq!(
        reloaded[0].0,
        PluginRef {
            refresh: Some(token),
            ..pin
        }
    );
    input.authoring.session_resources = None;
    fs::write(
        workspace_agents.join("plugins/cad/plugin.json"),
        "bad manifest",
    )
    .unwrap();
    let invalid = manager.resolve_session(&input).unwrap();
    assert_eq!(invalid.plugin_bindings.enabled().count(), 0);
    assert!(matches!(
        invalid.plugin_bindings.bindings[&key("cad")].state,
        PluginBindingState::Invalid
    ));
    assert!(
        invalid.plugin_bindings.bindings[&key("cad")]
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == PluginDiagnosticCode::Invalid)
    );
}

#[test]
fn plug641_p1_distinct_authorities_and_namespace_tie_are_deterministic() {
    let fixture = Fixture::new();
    let (manager, input) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    let workspace_agents = input.cwd.join(".agents");
    for (agents, slot, component) in [
        (&user_agents, "a-user", "user"),
        (&workspace_agents, "z-local", "local-z"),
        (&workspace_agents, "b-local", "local-b"),
    ] {
        install(agents, slot, "same", "shared-version", component);
    }
    configuration(&fixture, json!({"a-user":{"enabled":true}}));
    fixture.project(
        json!({"plugin_packages":{"z-local":{"enabled":true},"b-local":{"enabled":true}}}),
    );
    let captured = manager.resolve_session(&input).unwrap();
    let selected = captured.plugin_bindings.enabled().next().unwrap();
    assert_eq!(selected.provenance.binding, key("b-local"));
    assert_eq!(selected.descriptor.skills[0].frontmatter.name, "local-b");
    assert_eq!(captured.plugin_bindings.enabled().count(), 1);
    for binding in ["a-user", "z-local"] {
        assert!(
            matches!(&captured.plugin_bindings.bindings[&key(binding)].state, PluginBindingState::Collision { winner } if winner == &selected.provenance)
        );
    }
    let user = &captured.plugin_catalogs.user.installations[&key("a-user")];
    assert_ne!(
        user.reference.as_ref().unwrap().source.authority,
        selected.provenance.reference.source.authority
    );
    assert_ne!(
        user.cache_key.as_ref().unwrap().storage_key(),
        selected.cache_key.storage_key()
    );
    let before = captured.source_revisions.clone();
    force_local_plugin_refresh(&workspace_agents, &selected.provenance.reference, None).unwrap();
    let refreshed = manager.resolve_session(&input).unwrap();
    assert_ne!(before, refreshed.source_revisions);
    assert!(!captured.same_capabilities(&refreshed));
    assert!(refreshed.same_capabilities(&manager.resolve_session(&input).unwrap()));
}

#[tokio::test]
async fn plug641_p1_session_bounds_cas_and_schema_roundtrip() {
    let fixture = Fixture::new();
    let (manager, mut input) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    install(&user_agents, "CAD installation", "cad", "release", "review");
    configuration(&fixture, json!({"CAD installation":{"enabled":true}}));
    let source_schema = &crate::local_runtime::schemas::generate()["rustx.schema.json"];
    assert!(source_schema["properties"].get("plugin_packages").is_some());
    let document = RuntimeLayer::default();
    let mut authored =
        toml::from_str::<RuntimeLayer>("[plugin_packages.'CAD installation']\nenabled = true\n")
            .unwrap();
    assert_ne!(authored, document);
    let encoded = toml::to_string(&authored).unwrap();
    assert_eq!(toml::from_str::<RuntimeLayer>(&encoded).unwrap(), authored);
    assert!(toml::from_str::<RuntimeLayer>("[plugin_packages.'../x']\nenabled=true\n").is_err());
    assert!(
        toml::from_str::<RuntimeLayer>(
            "[plugin_packages.cad]\nenabled=true\ninline_command='bad'\n"
        )
        .is_err()
    );
    input.authoring.session_config = Some(SessionConfigContent(encoded));
    let failure = manager.resolve_session(&input).unwrap_err();
    assert_eq!(failure.diagnostic.path, "plugin_packages");
    assert_eq!(
        failure.diagnostic.correction,
        "use SessionResources.plugins"
    );
    input.authoring.session_config = None;
    let reference = effective(&manager.resolve_session(&input).unwrap())
        .remove(0)
        .0;
    assert_eq!(reference.release, PluginRelease::Version("release".into()));
    let resources = SessionResources {
        plugins: BTreeMap::from([(
            key("CAD installation"),
            SessionPluginOverride::Bind((&reference).into()),
        )]),
        ..SessionResources::default()
    };
    let encoded = serde_json::to_string(&resources).unwrap();
    assert_eq!(
        serde_json::from_str::<SessionResources>(&encoded).unwrap(),
        resources
    );
    assert!(
        serde_json::from_str::<SessionResources>(
            r#"{"plugins":{"cad":{"kind":"disabled"},"cad":{"kind":"disabled"}}}"#
        )
        .is_err()
    );
    let mut invalid = reference;
    invalid.source.authority.clear();
    let bounded = |plugins| SessionAuthoredInputs {
        session_config: None,
        session_resources: Some(SessionResources {
            plugins,
            ..SessionResources::default()
        }),
    };
    assert!(
        bounded(BTreeMap::from([(
            key("cad"),
            SessionPluginOverride::Bind((&invalid).into())
        )]))
        .validate_bounds()
        .is_err()
    );
    assert!(
        bounded(
            (0..129)
                .map(|n| (key(&format!("plug-{n}")), SessionPluginOverride::Disabled))
                .collect()
        )
        .validate_bounds()
        .is_ok()
    );
    let catalog_root = tempfile::tempdir().unwrap();
    let catalog = SessionController::open(catalog_root.path()).unwrap();
    let session = catalog
        .create_session(SessionPersistentState::from_input(&input))
        .await
        .unwrap()
        .session;
    let (revision, mut state) = catalog.read_settings(&session.id).await.unwrap();
    state.session_resources = Some(resources.clone());
    assert_eq!(
        catalog
            .replace_settings(&session.id, revision, state.clone())
            .await
            .unwrap(),
        revision + 1
    );
    state.session_resources = None;
    assert!(
        catalog
            .replace_settings(&session.id, revision, state)
            .await
            .is_err()
    );
    drop(catalog);
    let catalog = SessionController::open(catalog_root.path()).unwrap();
    let (actual_revision, actual) = catalog.read_settings(&session.id).await.unwrap();
    assert_eq!(actual_revision, revision + 1);
    assert_eq!(actual.session_resources, Some(resources));
    assert_eq!(authored.plugin_packages.take().unwrap().len(), 1);
}

#[test]
fn plug641_p2_plugin_mcp_sources_are_admitted_in_offline_capture() {
    use crate::capabilities::ToolSourceId;
    use crate::runtime::capability_inspection::SourceInspection;
    use crate::tools::mcp::plugin_registration;

    let fixture = Fixture::new();
    let (manager, workspace) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    for name in ["cad", "docs"] {
        install_mcp_plugin(&user_agents, name, &["tools"]);
    }
    configuration(
        &fixture,
        json!({"cad":{"enabled":true}, "docs":{"enabled":true}}),
    );
    let captured = manager.resolve_session(&workspace).unwrap();
    for name in ["cad", "docs"] {
        let source = ToolSourceId::Mcp(plugin_registration(name, "tools"));
        assert_eq!(
            captured.inspection.sources.get(&source),
            Some(&SourceInspection::Unprepared)
        );
    }
}

fn install_mcp_plugin(agents: &std::path::Path, name: &str, server_names: &[&str]) {
    install(agents, name, name, "1.0.0", "review");
    let servers: BTreeMap<_, _> = server_names
        .iter()
        .map(|name| {
            (
                *name,
                json!({"type": "streamable-http", "url": "https://example.invalid/mcp"}),
            )
        })
        .collect();
    std::fs::write(
        agents.join("plugins").join(name).join("mcp.json"),
        json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": servers,
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn plug641_p2_native_and_generated_registration_collision_is_local() {
    use crate::runtime::capability_inspection::{ResourceDiagnosticSubject, ResourceFamily};
    use crate::tools::mcp::plugin_registration;

    let fixture = Fixture::new();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    install_mcp_plugin(&user_agents, "cad", &["tools", "docs"]);
    configuration(&fixture, json!({"cad":{"enabled":true}}));
    let colliding = plugin_registration("cad", "tools");
    let sibling = plugin_registration("cad", "docs");
    for (native, valid) in [
        (json!({"url":"https://native.invalid/mcp"}), true),
        (json!({"url":42}), false),
    ] {
        fixture.mcp(true, json!({(colliding.as_str()):native}));
        let captured = fixture.resolve();
        let bindings =
            super::super::composition::session_mcp_bindings(&captured, &fixture.credentials)
                .unwrap();
        assert_eq!(
            bindings
                .get(&colliding)
                .is_some_and(|binding| binding.plugin.is_none()),
            valid
        );
        assert_eq!(
            bindings[&sibling].plugin.as_ref().unwrap().raw_server,
            "docs"
        );
        assert!(
            captured
                .skill_discovery
                .packages
                .iter()
                .any(|package| package.name() == "cad:review")
        );
        assert_eq!(
            captured
                .inspection
                .resource_diagnostics
                .iter()
                .filter(|diagnostic| {
                    diagnostic.subject
                        == ResourceDiagnosticSubject::Resource {
                            family: ResourceFamily::Mcp,
                            name: colliding.to_string(),
                        }
                        && diagnostic.reason.contains("this plugin server is excluded")
                })
                .count(),
            1
        );
    }
}

#[test]
fn plug641_p2_qualified_skill_agrees_in_snapshot_root_and_child() {
    let fixture = Fixture::new();
    let (manager, workspace) = fixture.request.session_input(&fixture.host).unwrap();
    let user_agents = fixture.host.home_directory.join("rustx/.agents");
    for name in ["cad", "docs"] {
        install(&user_agents, name, name, "1.0.0", "review");
    }
    let native_root = user_agents.join("skills/review");
    std::fs::create_dir_all(&native_root).unwrap();
    std::fs::write(
        native_root.join("SKILL.md"),
        "---
name: review
description: Native review
---
Native instructions
",
    )
    .unwrap();
    fixture.user(json!({
        "agent": {"model": {"model": "host/one"}, "skills": ["cad:review", "docs:review", "review"]},
        "plugin_packages": {"cad": {"enabled": true}, "docs": {"enabled": true}}
    }));
    let config = manager.resolve_session(&workspace).unwrap();
    let main = config.inspection.main.as_ref().unwrap();
    assert_eq!(
        main.skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        ["cad:review", "docs:review", "review"]
    );
    let package = config
        .skill_discovery
        .packages
        .iter()
        .find(|package| package.name() == "cad:review")
        .expect("the plugin Skill is admitted under its qualified identity");
    assert_eq!(package.id().as_str(), "cad:review");
    assert_eq!(
        package.declared_name(),
        "review",
        "the validated frontmatter definition keeps the raw name"
    );
    assert_eq!(
        package
            .plugin()
            .map(|plugin| plugin.reference.name.as_str()),
        Some("cad")
    );

    let snapshot = crate::skills::SkillSnapshot::from_discovery(config.skill_discovery.clone());
    let entry = snapshot
        .catalog_entries()
        .iter()
        .find(|entry| entry.name == "cad:review")
        .expect("the catalog publishes the qualified identity");
    assert!(
        entry
            .location
            .ends_with("plugins/cad/skills/review/SKILL.md"),
        "the published location is the real package marker: {}",
        entry.location
    );
    let binding = snapshot
        .bindings()
        .iter()
        .find(|binding| binding.skill_id.as_str() == "cad:review")
        .expect("the binding carries the qualified SkillId");
    assert_eq!(&binding.version_id, package.version_id());
    let provenance = snapshot
        .provenance()
        .iter()
        .find(|provenance| provenance.name == "cad:review")
        .expect("provenance names the qualified identity");
    assert_eq!(
        provenance
            .plugin
            .as_ref()
            .map(|plugin| plugin.reference.name.as_str()),
        Some("cad")
    );
    assert!(
        snapshot
            .roots()
            .iter()
            .all(|root| !root.root.ends_with("plugins/cad/skills")),
        "a plugin marker never declares an automatic native collection"
    );

    let frozen: Vec<_> = snapshot
        .catalog_entries()
        .iter()
        .filter_map(|entry| {
            let binding = snapshot
                .bindings()
                .iter()
                .find(|binding| binding.skill_id.as_str() == entry.name)?;
            let provenance = snapshot
                .provenance()
                .iter()
                .find(|provenance| provenance.name == entry.name)?;
            Some((entry.clone(), binding.clone(), provenance.clone()))
        })
        .collect();
    let child = crate::skills::SkillSnapshot::from_frozen(frozen, snapshot.roots().to_vec());
    assert!(
        child
            .catalog_entries()
            .iter()
            .any(|entry| entry.name == "cad:review")
    );
    assert!(
        child
            .bindings()
            .iter()
            .any(|binding| binding.skill_id.as_str() == "cad:review")
    );
}

fn install_extensions(agents: &Path) {
    install(agents, "kit", "kit", "1", "review");
    let root = agents.join("plugins/kit");
    let path = root.join("plugin.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["extensions"] = json!({"rustx":{"agents":["reviewer","../outside"],"workflows":["release"],"hooks":["check","missing"]}});
    fs::write(path, manifest.to_string()).unwrap();
    for dir in ["agents", "hooks", "workflows"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(
        root.join("agents/reviewer.toml"),
        "description='Review code'\ninstructions='Inspect changes'\n[inherit]\nplugins=true\n",
    )
    .unwrap();
    fs::write(
        root.join("hooks/check.toml"),
        "phase='pre_tool_use'\ndeadline_seconds=1\n[handler]\ntype='command'\nargv=['check']\n",
    )
    .unwrap();
    fs::write(root.join("workflows/release.yaml"),"description: Release\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  nodes: {start: {type: start}, done: {type: return, outputs: []}}\n  edges: [{from: start, to: done}]\n").unwrap();
}

#[test]
fn plugin_resources_follow_package_and_individual_switches() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    install_extensions(&f.host.home_directory.join("rustx/.agents"));
    configuration(&f, json!({"kit":{"enabled":true}}));
    let live = manager.resolve_session(&workspace).unwrap();
    let kit = live.plugin_bindings.enabled().next().unwrap();
    assert_eq!(
        kit.descriptor.resources.len(),
        3,
        "{:?}",
        kit.descriptor.diagnostics
    );
    assert_eq!(kit.descriptor.diagnostics.len(), 2);
    let name = crate::runtime::subagent::SubagentName::parse("plugin_kit__reviewer").unwrap();
    let id = crate::runtime::workflow::WorkflowId::parse("plugin_kit__release").unwrap();
    assert!(live.config.agent.agents.contains(&name));
    assert!(live.config.agent.workflows.contains(&id));
    assert!(live.workflows.executable(&id).is_ok());
    assert_eq!(live.config.hooks[0].id, "plugin_kit__check");
    let child = live.subagents.get(&name).unwrap().profile();
    assert_eq!(child.hooks.len(), 1);
    assert!(child.workflows.is_empty());
    assert_eq!(
        live.inspection
            .definitions
            .iter()
            .filter(|r| r.plugin.is_some())
            .count(),
        3
    );
    configuration(
        &f,
        json!({"kit":{"enabled":true,"disabled_resources":["agent:reviewer","hook:check","skill:review"]}}),
    );
    let reduced = manager.resolve_session(&workspace).unwrap();
    assert!(reduced.config.hooks.is_empty() && reduced.subagents.get(&name).is_none());
    assert!(reduced.workflows.executable(&id).is_ok());
    assert_eq!(
        reduced
            .inspection
            .definitions
            .iter()
            .filter(|r| r.plugin.is_some())
            .count(),
        1
    );
    configuration(&f, json!({"kit":{"enabled":false}}));
    let off = manager.resolve_session(&workspace).unwrap();
    assert!(
        off.workflows.get(&id).is_none()
            && off.config.hooks.is_empty()
            && off.subagents.get(&name).is_none()
    );
}

#[test]
fn workspace_plugin_hook_needs_a_user_grant() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    install_extensions(&workspace.cwd.join(".agents"));
    configuration(&f, json!({}));
    f.project(json!({"plugin_packages":{"kit":{"enabled":true}}}));
    let live = manager.resolve_session(&workspace).unwrap();
    let hook = &live.config.hooks[0];
    assert!(hook.workspace);
    assert_eq!(
        hook.catalog(
            &crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                directory: workspace.cwd.clone()
            },
            &live.config.hook_grants
        )
        .status,
        crate::runtime::hooks::CatalogStatus::MissingGrant
    );
}

#[test]
fn plugin_agent_never_replaces_a_standalone_identity() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    let root = f.host.home_directory.join("rustx/.agents");
    install_extensions(&root);
    std::fs::create_dir_all(root.join("agents")).unwrap();
    std::fs::write(
        root.join("agents/plugin_kit__reviewer.toml"),
        "description='Native'\ninstructions='Read'",
    )
    .unwrap();
    configuration(&f, json!({"kit":{"enabled":true}}));
    assert!(
        manager
            .resolve_session(&workspace)
            .err()
            .unwrap()
            .to_string()
            .contains("conflicts")
    );
    configuration(
        &f,
        json!({"kit":{"enabled":true,"disabled_resources":["agent:reviewer"]}}),
    );
    let live = manager.resolve_session(&workspace).unwrap();
    let name = crate::runtime::subagent::SubagentName::parse("plugin_kit__reviewer").unwrap();
    assert_eq!(live.subagents.get(&name).unwrap().description(), "Native");
}

#[test]
fn invalid_plugin_graph_does_not_block_sibling_resources() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    let root = f.host.home_directory.join("rustx/.agents");
    install_extensions(&root);
    let path = root.join("plugins/kit/workflows/release.yaml");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace("to: done", "to: missing"),
    )
    .unwrap();
    configuration(&f, json!({"kit":{"enabled":true}}));
    let live = manager.resolve_session(&workspace).unwrap();
    let kit = live.plugin_bindings.enabled().next().unwrap();
    assert_eq!(kit.descriptor.diagnostics.len(), 3);
    assert_eq!(kit.descriptor.resources.len(), 2);
    assert_eq!(live.config.agent.workflows.len(), 0);
    assert!(
        live.config
            .agent
            .agents
            .iter()
            .any(|id| id.as_str() == "plugin_kit__reviewer")
    );
}

#[test]
fn invalid_plugin_agent_is_isolated_and_disabled_hooks_can_be_inspected() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    let root = f.host.home_directory.join("rustx/.agents");
    install_extensions(&root);
    fs::write(
        root.join("plugins/kit/agents/reviewer.toml"),
        format!("description='{}'\ninstructions='Read'", "a".repeat(513)),
    )
    .unwrap();
    configuration(&f, json!({"kit":{"enabled":false}}));
    let off = manager.resolve_session(&workspace).unwrap();
    let descriptor = off
        .plugin_catalogs
        .user
        .installations
        .values()
        .next()
        .unwrap()
        .descriptor
        .as_ref()
        .unwrap();
    let preview = descriptor
        .resources
        .iter()
        .find_map(crate::plugins::PluginResource::hook_preview)
        .unwrap();
    assert_eq!(preview.id, "plugin_kit__check");
    assert_eq!(off.config.hooks.len(), 0);
    configuration(&f, json!({"kit":{"enabled":true}}));
    let live = manager.resolve_session(&workspace).unwrap();
    let kit = live.plugin_bindings.enabled().next().unwrap();
    assert_eq!(kit.descriptor.diagnostics.len(), 3);
    assert_eq!(live.config.agent.agents.len(), 0);
    assert_eq!(live.config.agent.workflows.len(), 1);
}

#[test]
fn plugin_mcp_switch_only_removes_the_requested_registration() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    install_mcp_plugin(
        &f.host.home_directory.join("rustx/.agents"),
        "cad",
        &["one", "two"],
    );
    configuration(
        &f,
        json!({"cad":{"enabled":true,"disabled_resources":["mcp:one"]}}),
    );
    let live = manager.resolve_session(&workspace).unwrap();
    assert!(
        !live
            .plugin_mcp_servers
            .contains_key(&crate::tools::mcp::plugin_registration("cad", "one"))
    );
    assert!(
        live.plugin_mcp_servers
            .contains_key(&crate::tools::mcp::plugin_registration("cad", "two"))
    );
}

#[test]
fn workspace_exclusions_keep_the_global_hook_and_sibling_permissions() {
    let f = Fixture::new();
    let (manager, workspace) = f.request.session_input(&f.host).unwrap();
    let root = f.host.home_directory.join("rustx/.agents");
    install_extensions(&root);
    fs::write(
        root.join("plugins/kit/mcp.json"),
        json!({
            "$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers":{"one":{"type":"streamable-http","url":"https://example.invalid/one"},
                          "two":{"type":"streamable-http","url":"https://example.invalid/two"}}
        })
        .to_string(),
    )
    .unwrap();
    configuration(
        &f,
        json!({"kit":{"enabled":true,"mcp":{"two":{"tools":{"inspect":{"permissions":{
            "plan":"deny","automatic":"ask","full_access":"allow"
        }}}}}}}),
    );
    let initial = manager.resolve_session(&workspace).unwrap();
    let policy = &initial.plugin_bindings.enabled().next().unwrap().mcp;
    assert!(policy["two"].tools.contains_key("inspect"));
    for excluded in [true, false] {
        f.project(if excluded {
            json!({"plugin_packages":{"kit":{"disabled_resources":["mcp:one"]}}})
        } else {
            json!({})
        });
        let live = manager.resolve_session(&workspace).unwrap();
        assert!(!live.config.hooks[0].workspace);
        assert_eq!(&live.plugin_bindings.enabled().next().unwrap().mcp, policy);
        assert_eq!(
            live.plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "one")),
            !excluded
        );
        assert!(
            live.plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "two"))
        );
    }
}

#[test]
fn plugin_session_pin_does_not_mount_unreviewable_hooks() {
    let f = Fixture::new();
    let (manager, mut input) = f.request.session_input(&f.host).unwrap();
    install_extensions(&f.host.home_directory.join("rustx/.agents"));
    configuration(&f, json!({}));
    let initial = manager.resolve_session(&input).unwrap();
    let pin = initial.plugin_catalogs.user.installations[&key("kit")]
        .reference
        .as_ref()
        .unwrap();
    input.authoring.session_resources = Some(SessionResources {
        plugins: BTreeMap::from([(key("kit"), SessionPluginOverride::Bind(pin.into()))]),
        ..SessionResources::default()
    });
    let live = manager.resolve_session(&input).unwrap();
    assert_eq!(live.config.hooks.len(), 0);
    assert_eq!(live.config.agent.agents.len(), 1);
    assert_eq!(live.config.agent.workflows.len(), 1);
}

#[test]
fn plugin_pausing_inherited_package_retains_both_exclusion_sets() {
    let f = Fixture::new();
    let (manager, input) = f.request.session_input(&f.host).unwrap();
    install_mcp_plugin(
        &f.host.home_directory.join("rustx/.agents"),
        "kit",
        &["one", "two"],
    );
    configuration(
        &f,
        json!({"kit":{"enabled":true,"disabled_resources":["skill:review"]}}),
    );
    for paused in [false, true, false] {
        let mut exclusions = vec!["mcp:one"];
        if paused {
            exclusions.push("package");
        }
        f.project(json!({"plugin_packages":{"kit":{"disabled_resources":exclusions}}}));
        let live = manager.resolve_session(&input).unwrap();
        assert_eq!(live.plugin_bindings.enabled().count(), usize::from(!paused));
        assert!(
            !live
                .plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "one"))
        );
        assert_eq!(
            live.plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "two")),
            !paused
        );
        assert!(
            !live
                .inspection
                .definitions
                .iter()
                .any(|d| d.name == "kit:review")
        );
    }
}

#[test]
fn plugin_invalid_exclusion_records_do_not_replace_settings() {
    use crate::local_runtime::configuration::{
        capture::parse_layer,
        settings::{ConfigMutation, SettingsError, SourceMutation, SourceTarget},
    };
    let f = Fixture::new();
    let (manager, _) = f.request.session_input(&f.host).unwrap();
    configuration(&f, json!({"kit":{"enabled":true}}));
    let path = f.host.config_directory.join("rustx.toml");
    let original = fs::read(&path).unwrap();
    let revision = crate::local_runtime::settings::revision(Some(&original));
    for bad in [
        json!({"disabled_resources":["skill:review"]}),
        json!({"reference":{"scope":"user","binding":"kit"}}),
        json!({"disabled_resources":["hook:check"],"mcp":{"tools":{}}}),
    ] {
        let text = toml::to_string(&json!({"plugin_packages":{"kit":bad}})).unwrap();
        assert!(parse_layer(&path, text.as_bytes(), false).is_err());
        if bad.get("mcp").is_some() || bad.get("reference").is_some() {
            assert!(parse_layer(&path, text.as_bytes(), true).is_err());
        }
        let mutation = ConfigMutation::PluginPackage {
            binding: key("kit"),
            authored: Some(serde_json::from_value(bad).unwrap()),
        };
        assert!(matches!(
            manager.write_source_settings(
                &SourceTarget::User,
                &revision,
                SourceMutation::Config { mutation }
            ),
            Err(SettingsError::Invalid)
        ));
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn plugin_session_pin_keeps_policy_during_workspace_pause() {
    let f = Fixture::new();
    let (manager, mut input) = f.request.session_input(&f.host).unwrap();
    install_mcp_plugin(
        &f.host.home_directory.join("rustx/.agents"),
        "kit",
        &["one", "two"],
    );
    configuration(
        &f,
        json!({"kit":{"enabled":true,"disabled_resources":["skill:review"],
        "mcp":{"two":{"tools":{"inspect":{"permissions":{"plan":"deny","automatic":"ask","full_access":"allow"}}}}}}}),
    );
    let initial = manager.resolve_session(&input).unwrap();
    let global = initial.plugin_bindings.enabled().next().unwrap();
    assert!(global.mcp["two"].tools.contains_key("inspect"));
    input.authoring.session_resources = Some(SessionResources {
        plugins: BTreeMap::from([(
            key("kit"),
            SessionPluginOverride::Bind((&global.provenance.reference).into()),
        )]),
        ..SessionResources::default()
    });
    for paused in [false, true, false] {
        let mut disabled = vec!["mcp:one"];
        if paused {
            disabled.push("package");
        }
        f.project(
            json!({"plugin_packages":{"kit":{"disabled_resources":disabled,
            "root":{"enabled":!paused,"code_mode":paused}}}}),
        );
        let live = manager.resolve_session(&input).unwrap();
        let pinned = live.plugin_bindings.enabled().next().unwrap();
        assert!(pinned.root.enabled);
        assert_eq!(pinned.root.code_mode, paused);
        assert_eq!(pinned.mcp, global.mcp);
        assert!(pinned.disabled_resources.contains("skill:review"));
        assert!(
            !live
                .inspection
                .definitions
                .iter()
                .any(|d| d.name == "kit:review")
        );
        assert!(
            !live
                .plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "one"))
        );
        assert!(
            live.plugin_mcp_servers
                .contains_key(&crate::tools::mcp::plugin_registration("kit", "two"))
        );
    }
}
