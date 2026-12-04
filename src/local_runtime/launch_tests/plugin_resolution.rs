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
    input.authoring.session_resources = choice(SessionPluginOverride::Bind(pin.clone()));
    assert_eq!(
        effective(&manager.resolve_session(&input).unwrap())[0].0,
        pin
    );
    let token = force_local_plugin_refresh(&user_agents, key("cad"), None).unwrap();
    let stale_pin = manager.resolve_session(&input).unwrap();
    assert!(matches!(
        stale_pin.plugin_bindings.bindings[&key("cad")].state,
        PluginBindingState::Unavailable
    ));
    assert_eq!(stale_pin.plugin_bindings.enabled().count(), 0);
    assert_eq!(
        stale_pin.plugin_catalogs.user.installations[&key("cad")]
            .reference
            .as_ref()
            .unwrap()
            .refresh
            .as_deref(),
        Some(token.as_str())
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
    force_local_plugin_refresh(&workspace_agents, key("b-local"), None).unwrap();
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
            SessionPluginOverride::Bind(reference.clone()),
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
    let mut oversized = reference;
    oversized.release = PluginRelease::Version("v".repeat(512 * 1024));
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
            SessionPluginOverride::Bind(oversized)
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
        .is_err()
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

/// The plugin-qualified Skill identity is applied before merge and snapshot:
/// package name, `SkillId`, catalog entry, binding and provenance agree, the
/// parsed frontmatter keeps its raw name, and a child freezes the same name.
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

    // The one-shot child installs the parent's frozen metadata verbatim.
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
