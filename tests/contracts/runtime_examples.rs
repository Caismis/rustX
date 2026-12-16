use std::path::{Path, PathBuf};

use rustx::local_runtime::CurrentRuntimeConfig;
use rustx::model::catalog::{MapCredentialEnvironment, ModelCatalog, ModelProfileId, ModelRef};
use rustx::model::session::AuxiliaryModelPolicy;
use rustx::model::types::ModelProtocol;
use rustx::skills::{SkillDiscovery, SkillDiscoveryConfig};
use rustx::tools::types::ToolExecutionPolicy;

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/local-runtime")
}

fn read_example(name: &str) -> Vec<u8> {
    std::fs::read(examples_root().join(name)).expect("committed example file")
}

fn example_catalog() -> ModelCatalog {
    let document: rustx::local_runtime::authoring::RuntimeLayer =
        rustx::toml_authoring::parse(&read_example("rustx.toml")).unwrap();
    ModelCatalog::from_document(
        rustx::model::authoring::Catalog {
            providers: document.providers.unwrap(),
            models: document.models.unwrap(),
        }
        .into(),
    )
    .unwrap()
}

#[test]
fn committed_configuration_examples_are_commented_toml() {
    {
        let name = "rustx.toml";
        let bytes = read_example(name);
        let text = String::from_utf8(bytes.clone()).expect("committed example is UTF-8");
        assert!(
            text.contains("# "),
            "{name} must explain its fields in place"
        );
        assert!(
            serde_json::from_slice::<serde_json::Value>(&bytes).is_err(),
            "{name} must exercise the TOML reader, not merely be valid JSON"
        );
    }
}

#[test]
fn committed_model_example_uses_the_production_catalog_contract() {
    let catalog = example_catalog();
    let model_ref = ModelRef::parse("example/demo-model").expect("canonical model reference");
    let model = catalog.model(&model_ref).expect("example model exists");
    assert_eq!(model.protocol, ModelProtocol::OpenAiChatCompletions);
    assert_eq!(model.context_window, 128_000);
    assert_eq!(model.max_output_tokens, 4_096);
    assert_eq!(model.compat, rustx::model::ModelCompat::default());
    // A Model with profiles declares no model-level native parameters.
    assert!(model.request_params.is_empty());
    assert_eq!(model.default_profile.as_ref().unwrap().as_str(), "off");
    assert_eq!(model.profiles.len(), 2);
    let off = ModelProfileId::new("off");
    let on = ModelProfileId::new("on");
    assert_eq!(model.profiles[&off].max_output_tokens, None);
    assert_eq!(model.profiles[&on].max_output_tokens, Some(2_048));
    assert_eq!(
        serde_json::Value::Object(model.profiles[&off].request_params.clone()),
        serde_json::json!({"temperature": 0.2})
    );
    assert_eq!(
        serde_json::Value::Object(model.profiles[&on].request_params.clone()),
        serde_json::json!({"temperature": 0.2, "reasoning_effort": "low"})
    );

    let resolved = catalog
        .resolve(&MapCredentialEnvironment::new([(
            "RUSTX_EXAMPLE_API_KEY".to_owned(),
            "example-secret".to_owned(),
        )]))
        .expect("example credential reference resolves");
    let provider = resolved
        .provider(&rustx::model::catalog::ProviderId::new("example"))
        .expect("example provider exists");
    assert_eq!(provider.base_url(), "https://api.example.invalid/v1");
    assert_eq!(
        provider.credential_source(),
        rustx::model::catalog::CredentialSourceView::Environment {
            variable: "RUSTX_EXAMPLE_API_KEY".to_owned()
        }
    );
}

#[test]
fn committed_runtime_config_selects_a_catalog_model_and_configures_runtime_policy() {
    let catalog = example_catalog();
    let config = CurrentRuntimeConfig::from_toml_slice(&read_example("rustx.toml"))
        .expect("rustx.toml must parse through CurrentRuntimeConfig");

    assert_eq!(
        config.initial_model().model.to_string(),
        "example/demo-model"
    );
    catalog
        .model(&config.initial_model().model)
        .expect("configured model must exist in the example catalog");
    assert_eq!(
        config.initial_model().profile.as_ref().unwrap().as_str(),
        "off"
    );
    assert_eq!(
        serde_json::Value::Object(config.initial_model().request_params.clone()),
        serde_json::json!({"top_p": 0.9})
    );
    assert_eq!(config.initial_model().max_output_tokens, Some(2_048));
    assert_eq!(
        config.initial_model().auxiliary,
        AuxiliaryModelPolicy::default()
    );
    assert!(config.agent.extensions.time.enabled);
    assert_eq!(
        config.agent.extensions.time.timezone,
        Some(chrono_tz::Asia::Tokyo)
    );
    assert!(
        config
            .extension_composition()
            .agent_status()
            .unwrap()
            .background
            .enabled
    );
    assert!(config.mcp_servers.is_empty());
    assert_eq!(config.environment["RUSTX_EXAMPLE_MODE"], "local-runtime");
    assert!(
        config
            .agent
            .agents
            .iter()
            .any(|name| name.as_str() == "navigator")
    );
    assert_eq!(
        std::fs::read_dir(examples_root().join(".agents/agents"))
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "toml"))
            .count(),
        4
    );
    assert_eq!(
        config
            .agent
            .agents
            .iter()
            .map(rustx::runtime::subagent::SubagentName::as_str)
            .collect::<Vec<_>>(),
        vec!["navigator"]
    );
    assert_eq!(
        config
            .agent
            .workflows
            .iter()
            .map(rustx::runtime::workflow::WorkflowId::as_str)
            .collect::<Vec<_>>(),
        vec!["parallel_review", "implement_and_review"]
    );

    // Issue #544: composition uses product-default NativeToolPolicies; Bash
    // remains ForegroundOnly without authored native_tools overlays.
    let policies = rustx::tools::NativeToolPolicies::default();
    assert_eq!(policies.read.execution, ToolExecutionPolicy::ForegroundOnly);
    assert_eq!(policies.bash.execution, ToolExecutionPolicy::ForegroundOnly);
    assert_eq!(policies.grep.execution, ToolExecutionPolicy::ForegroundOnly);
    assert_eq!(policies.edit.execution, ToolExecutionPolicy::ForegroundOnly);
}

#[cfg(feature = "test-support")]
#[test]
fn committed_echo_package_has_a_valid_authored_source() {
    let workspace_path = examples_root();
    let workspace = rustx::tools::Workspace::new(&workspace_path).expect("example workspace");
    let user = tempfile::tempdir().unwrap();
    let catalog = rustx::local_runtime::managed_python_resources::discover(
        Some(workspace.root()),
        user.path(),
    )
    .unwrap();
    assert_eq!(catalog.packages().len(), 1);
    let package = catalog.packages()
        [&rustx::capabilities::ToolSourceId::ManagedPython("echo".into())]
        .as_ref()
        .expect("committed echo package must be valid");
    assert_eq!(package.name(), "echo");
    let file_names: Vec<&str> = package
        .files()
        .iter()
        .map(|path| path.to_str().expect("UTF-8 package path"))
        .collect();
    assert!(file_names.contains(&"server.py"));
    assert!(file_names.contains(&"requirements.txt"));
    // The example declares no dependencies; rustX pins FastMCP itself.
    assert_eq!(package.requirements(), Vec::<String>::new());
}

#[test]
fn committed_example_skill_is_found_by_project_agents_discovery() {
    let workspace_path = examples_root();
    let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(
        workspace_path.join(".agents/skills"),
    ))
    .discover();
    assert_eq!(
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>(),
        vec!["review-guidance"]
    );
    assert_eq!(outcome.diagnostics, []);
    assert!(outcome.packages[0].description().contains("bounded"));
}

#[test]
fn plug641_p7_documented_example_loads_and_routes() {
    use rustx::capabilities::{
        ToolSourceId,
        selection::{SourceExposure, SourcePolicyDocument, SourceToolSelection},
    };
    use rustx::local_runtime::configuration::{
        SessionConfigInput, UserConfigManager, UserConfigSources,
    };
    use rustx::runtime::capability_inspection::ResourceFamily;
    use rustx::tools::mcp::names::{PluginToolIdentity, allocate};

    let home = tempfile::tempdir().unwrap();
    let workspace = examples_root().join("agent-plugins");
    // The example inherits a User model, just as it does in a configured Session.
    let base: toml::Value =
        toml::from_str(std::str::from_utf8(&read_example("rustx.toml")).unwrap()).unwrap();
    let config_path = home.path().join("user.toml");
    let user = toml::toml! {
        providers = (base["providers"].clone())
        models = (base["models"].clone())
        [agent.model]
        model = "example/demo-model"
    };
    std::fs::write(&config_path, toml::to_string(&user).unwrap()).unwrap();
    let manager = UserConfigManager::new(UserConfigSources {
        home_directory: home.path().to_owned(),
        config_path,
        runtime_root: home.path().join("runtime"),
    })
    .unwrap();
    let resolved = manager
        .resolve_session(&SessionConfigInput::new(workspace))
        .unwrap();
    let inspection = resolved.resource_inspection();
    assert_eq!(inspection.resource_diagnostics, []);
    // Missing native Skill collections are ordinary discovery facts.
    assert!(
        inspection
            .skill_diagnostics
            .iter()
            .all(|diagnostic| matches!(
                diagnostic,
                rustx::skills::SkillDiagnostic::SourceRootMissing { .. }
            )),
        "{:?}",
        inspection.skill_diagnostics
    );
    let skills = &inspection
        .main
        .as_ref()
        .expect("resolved Root Agent")
        .skills;
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "cad:review");
    let plugin = skills[0].plugin.as_ref().expect("package provenance");
    let servers: Vec<_> = inspection
        .definitions
        .iter()
        .filter(|d| d.family == ResourceFamily::Mcp && d.valid && d.plugin.as_ref() == Some(plugin))
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(servers, ["plugin:cad:reference", "plugin:cad:tools"]);

    let selectors = &resolved.config().agent.tools.sources;
    assert_eq!(selectors.len(), 1);
    let Some((
        ToolSourceId::Mcp(registration),
        SourcePolicyDocument {
            exposure: SourceExposure::Direct,
            selection: SourceToolSelection::Exact(tools),
            tool_exposure,
        },
    )) = selectors.first_key_value()
    else {
        panic!("expected one exact MCP selection, got {selectors:?}");
    };
    assert!(tool_exposure.is_empty());
    assert_eq!(registration.as_str(), servers[1]);
    let tools = tools.as_slice();
    assert_eq!(tools, &["search"]);
    let identity = PluginToolIdentity {
        registration: registration.clone(),
        plugin: plugin.reference.name.clone(),
        raw_server: "tools".into(),
        raw_tool: tools[0].clone(),
    };
    let aliases = allocate(&std::collections::BTreeSet::default(), &[identity]).unwrap();
    assert_eq!(
        aliases[&(registration.clone(), "search".into())],
        "mcp__cad__tools__search"
    );
}

#[test]
fn every_shipped_workflow_is_discovered_and_compiles() {
    use rustx::runtime::workflow::{WorkflowDefinition, WorkflowProgram};
    let directory = examples_root().join(".agents/workflows");
    let mut paths = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "yaml"))
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(paths.len(), 2);
    for path in paths {
        let id = rustx::runtime::workflow::WorkflowId::parse(
            path.file_stem().unwrap().to_str().unwrap(),
        )
        .unwrap();
        let definition: WorkflowDefinition =
            serde_yaml_ng::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        WorkflowProgram::compile(id.clone(), definition)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
}

#[test]
fn reference_authoring_errors_fail_before_execution() {
    use rustx::runtime::workflow::{WorkflowDefinition, WorkflowId, WorkflowProgram};
    let source: serde_json::Value =
        serde_yaml_ng::from_slice(&read_example(".agents/workflows/implement_and_review.yaml"))
            .unwrap();
    let cases = [
        (
            "/block/nodes/plan/task/2/path",
            serde_json::json!(["args", "missing"]),
        ),
        (
            "/block/nodes/repair/body/nodes/implement/task/2/path",
            serde_json::json!(["implemented"]),
        ),
        ("/block/nodes/repair/loop_count", serde_json::json!(0)),
        (
            "/block/nodes/plan/task/2/path",
            serde_json::json!(["repair"]),
        ),
        (
            "/block/nodes/repair/body/edges/0/to",
            serde_json::json!("missing_node"),
        ),
    ];
    for (pointer, value) in cases {
        let mut invalid = source.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let definition: WorkflowDefinition = serde_json::from_value(invalid).unwrap();
        let error = WorkflowProgram::compile(
            WorkflowId::parse("implement_and_review").unwrap(),
            definition,
        )
        .unwrap_err();
        let diagnostic = error.to_string();
        let expected_node = if pointer.ends_with("/to") {
            "missing_node"
        } else if pointer.contains("/check/") {
            "check"
        } else if pointer.contains("/implement/") {
            "implement"
        } else if pointer.ends_with("loop_count") {
            "repair"
        } else {
            "plan"
        };
        assert!(
            diagnostic.contains(expected_node),
            "{pointer}: {diagnostic}"
        );

        assert!(
            !diagnostic.is_empty() && diagnostic.len() < 2048,
            "{pointer}: {diagnostic}"
        );
    }
}

#[test]
fn current_product_surfaces_cannot_reintroduce_obsolete_authoring() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let obsolete = [
        "settings.jsonc",
        "models.jsonc",
        "rustx.jsonc",
        "request_params_json",
        "reasoning_profile",
        "reasoningProfile",
        "ReasoningProfile",
        "defaultTools",
        "pythonSources",
        "--no-tools",
        "--no-skills",
        ".agents/subagents/",
        "~/.config/rustx/skills",
    ];
    for path in [
        "README.md",
        "docs/runtime-resources.md",
        "docs/subagent-resources.md",
        "docs/capability-inspection.md",
        "docs/invariants.md",
        "docs/configuration.md",
        "examples/local-runtime/README.md",
        "tui/README.md",
        "src/local_runtime/cli.rs",
        "tui/src/cli.ts",
        "schemas/rustx.schema.json",
        "schemas/agent.schema.json",
    ] {
        let text = std::fs::read_to_string(root.join(path)).unwrap();
        // CLI unit tests deliberately exercise rejected historical spellings.
        let product = text.split("#[cfg(test)]").next().unwrap();
        for spelling in obsolete {
            // Match obsolete identifiers, allowing the distinct Model-owned
            // reasoning_profile_order / reasoningProfileOrder metadata.
            let present = if matches!(
                spelling,
                "reasoning_profile" | "reasoningProfile" | "ReasoningProfile"
            ) {
                product
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|token| token == spelling)
            } else {
                product.contains(spelling)
            };
            assert!(!present, "{path} contains obsolete {spelling}");
        }
    }
}

/// The configuration reference's Provider/Model example is real authoring: it
/// parses through the source boundary, validates as a catalog, and resolves
/// the documented Profile semantics.
#[test]
fn configuration_reference_model_example_parses_validates_and_resolves() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/configuration.md"),
    )
    .unwrap();
    let start = text
        .find("```toml\n[providers.service]")
        .expect("model example")
        + 8;
    let block = &text[start..start + text[start..].find("```").unwrap()];
    let document: rustx::local_runtime::authoring::RuntimeLayer =
        rustx::toml_authoring::parse(block.as_bytes()).unwrap();
    let catalog = ModelCatalog::from_document(
        rustx::model::authoring::Catalog {
            providers: document.providers.clone().unwrap(),
            models: document.models.clone().unwrap(),
        }
        .into(),
    )
    .unwrap();
    let thinker = catalog.model(&ModelRef::parse("thinker").unwrap()).unwrap();
    assert_eq!(
        thinker.default_profile.as_ref().unwrap().as_str(),
        "balanced"
    );
    assert!(thinker.request_params.is_empty());
    assert_eq!(
        thinker.profiles[&ModelProfileId::new("precise")].request_params["stop"],
        serde_json::json!(["\n\n"])
    );
    let config = document.resolve().unwrap();
    let registry = rustx::model::invocation::ModelBindingRegistry::new(
        catalog
            .resolve(&MapCredentialEnvironment::new([(
                "SERVICE_API_KEY".to_owned(),
                "documented".to_owned(),
            )]))
            .unwrap(),
    )
    .unwrap();
    let invocation = registry
        .resolve(&config.initial_model().selection())
        .unwrap();
    assert_eq!(invocation.profile().unwrap().as_str(), "fast");
    assert_eq!(invocation.max_output_tokens(), 2048);
    assert_eq!(
        serde_json::Value::Object(invocation.request_params().clone()),
        serde_json::json!({"reasoning_effort": "low", "seed": 7})
    );
    let fast = registry
        .resolve(&rustx::model::invocation::ModelSelection::of(
            ModelRef::parse("fast").unwrap(),
        ))
        .unwrap();
    assert_eq!(
        serde_json::Value::Object(fast.request_params().clone()),
        serde_json::json!({"temperature": 0.2, "vendor": {"nested_option": true, "unset": null}})
    );
}
