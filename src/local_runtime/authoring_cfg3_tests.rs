use super::*;
use crate::local_runtime::config::{McpStartupPolicyDocument, SubagentsDocument};

fn parse(text: &str) -> RuntimeLayer {
    crate::toml_authoring::parse(text.as_bytes()).unwrap()
}

fn workspace() -> Origin {
    Origin::Workspace {
        document: "/workspace/rustx.toml".into(),
        base: "/workspace".into(),
    }
}

fn overlay(lower: &str, upper: &str) -> (RuntimeLayer, Origins) {
    let mut target = RuntimeLayer::default();
    let mut origins = Origins::new();
    target.overlay(
        parse(lower),
        &Origin::User {
            document: "/home/user/rustx/rustx.toml".into(),
            base: "/home/user/rustx".into(),
        },
        &mut origins,
    );
    target.overlay(parse(upper), &workspace(), &mut origins);
    (target, origins)
}

fn effective(lower: &str, upper: &str) -> (CurrentRuntimeConfig, Origins) {
    let (layer, mut origins) = overlay(lower, upper);
    let config = layer.resolve().unwrap();
    RuntimeLayer::record_default_origins(&config, &mut origins);
    (config, origins)
}

const LOWER: &str = r#"
[agent.model]
model = "p/lower"
request_params = '{"vendor":{"flag":true}}'
max_output_tokens = { mode = "limit", tokens = 123 }
profile = "lower"
auxiliary = { mode = "explicit", model = "p/summary" }
[model_timeout_policy]
response_start_timeout_seconds = 1.234
stream_idle_timeout_seconds = 5.678
[tool_deadline_policy]
hard_deadline_seconds = 4.321
idle_liveness_seconds = { mode = "window", seconds = 8.765 }
[subagents]
max_concurrent = 17
[environment]
A = "lower"
B = "retained"
"#;

#[test]
fn absent_atomic_dimensions_inherit() {
    let (config, _) = effective(LOWER, "");
    assert_eq!(config.initial_model().model.to_string(), "p/lower");
    assert_eq!(config.initial_model().max_output_tokens, Some(123));
    let crate::model::session::AuxiliaryModelPolicy::Explicit { model, .. } =
        &config.initial_model().auxiliary
    else {
        panic!("expected explicit auxiliary");
    };
    assert_eq!(model.as_str(), "p/summary");
    assert_eq!(
        config
            .model_timeout_policy
            .stream_idle_timeout_seconds
            .as_millis(),
        5678
    );
    assert_eq!(
        config.tool_deadline_policy.idle_liveness_seconds,
        Some(Seconds::from_millis(8765))
    );
    assert_eq!(config.subagents.max_concurrent, 17);
}

#[test]
fn removed_context_settings_are_rejected_in_authored_documents() {
    for text in [
        "[context]\nreserve_tokens = 321",
        "[context]\nkeep_recent_tokens = 654",
        "[context]\nsummary_output_cap = { mode = 'limit', tokens = 111 }",
        "[context.summary_output_cap]\nmode = 'model_limit'",
        "context.reserve_tokens = 321",
        "context = { keep_recent_tokens = 654 }",
    ] {
        let error = parse_runtime_layer(text.as_bytes())
            .expect_err("obsolete context settings must fail")
            .into_detail();
        assert!(
            error.contains("context") && error.contains("remove"),
            "{text}: {error}"
        );
    }
}

#[test]
fn model_selection_replacement_cannot_inherit_request_fields() {
    let (config, origins) = effective(LOWER, "[agent.model]\nmodel = 'p/upper'");
    assert_eq!(
        config.initial_model(),
        &SessionModelConfig::of(ModelRef::parse("p/upper").unwrap())
    );
    for field in [
        "model",
        "request_params",
        "profile",
        "max_output_tokens",
        "auxiliary",
    ] {
        assert_eq!(origins[&format!("agent.model.{field}")], workspace());
    }
}

#[test]
fn incomplete_higher_model_selection_does_not_borrow_lower_identity() {
    for text in ["[agent.model]", "[agent.model]\nrequest_params = '{}'"] {
        let (layer, _) = overlay(LOWER, text);
        let config = layer.resolve().unwrap();
        assert!(config.agent.model.is_none(), "{text}");
        assert!(config.validate().is_err(), "{text}");
    }
}

#[test]
fn timeout_and_deadline_fields_inherit_independently() {
    let (config, origins) = effective(
        LOWER,
        "[model_timeout_policy]\nresponse_start_timeout_seconds = 0.888\n[tool_deadline_policy]\nhard_deadline_seconds = 0.777",
    );
    assert_eq!(
        config
            .model_timeout_policy
            .response_start_timeout_seconds
            .as_millis(),
        888
    );
    assert_eq!(
        config.model_timeout_policy.stream_idle_timeout_seconds,
        Seconds::from_millis(5678)
    );
    assert_eq!(
        config
            .tool_deadline_policy
            .hard_deadline_seconds
            .as_millis(),
        777
    );
    assert_eq!(
        config.tool_deadline_policy.idle_liveness_seconds,
        Some(Seconds::from_millis(8765))
    );
    for key in [
        "model_timeout_policy.stream_idle_timeout_seconds",
        "tool_deadline_policy.idle_liveness_seconds",
    ] {
        assert!(matches!(origins[key], Origin::User { .. }));
    }
    for key in [
        "model_timeout_policy.response_start_timeout_seconds",
        "tool_deadline_policy.hard_deadline_seconds",
    ] {
        assert_eq!(origins[key], workspace());
    }
}

#[test]
fn empty_timeout_tables_inherit_both_fields() {
    let (config, _) = effective(
        LOWER,
        "[model_timeout_policy]\n[tool_deadline_policy]\n[subagents]",
    );
    let (lower, _) = effective(LOWER, "");
    assert_eq!(config.model_timeout_policy, lower.model_timeout_policy);
    assert_eq!(config.tool_deadline_policy, lower.tool_deadline_policy);
    assert_eq!(config.subagents, SubagentsDocument::default());
}

#[test]
fn mcp_startup_policy_defaults_replaces_and_preserves_provenance() {
    let lower = "[agent.model]\nmodel = 'p/model'\n[mcp_startup_policy]\nwait_timeout_seconds = 42";
    let (defaults, origins) = effective("", "");
    assert_eq!(
        defaults.mcp_startup_policy.wait_timeout_seconds.as_millis(),
        15_000
    );
    assert_eq!(
        origins["mcp_startup_policy.wait_timeout_seconds"],
        Origin::Builtin
    );
    let (inherited, origins) = effective(lower, "");
    assert_eq!(
        inherited
            .mcp_startup_policy
            .wait_timeout_seconds
            .as_millis(),
        42_000
    );
    assert!(matches!(
        origins["mcp_startup_policy.wait_timeout_seconds"],
        Origin::User { .. }
    ));
    let (reset, origins) = effective(lower, "[mcp_startup_policy]");
    assert_eq!(
        reset.mcp_startup_policy,
        McpStartupPolicyDocument::default()
    );
    assert_eq!(
        origins["mcp_startup_policy.wait_timeout_seconds"],
        workspace()
    );
    let (overridden, origins) = effective(lower, "[mcp_startup_policy]\nwait_timeout_seconds = 7");
    assert_eq!(
        overridden
            .mcp_startup_policy
            .wait_timeout_seconds
            .as_millis(),
        7_000
    );
    assert_eq!(
        origins["mcp_startup_policy.wait_timeout_seconds"],
        workspace()
    );
}

#[test]
fn mcp_startup_policy_round_trips_through_authored_and_redacted_documents() {
    let authored = parse("[mcp_startup_policy]\nwait_timeout_seconds = 23.5");
    let encoded = toml::to_string(&authored).unwrap();
    assert_eq!(parse(&encoded), authored);
    let redacted = authored.clone().project(|_| (), |_| Vec::<String>::new());
    assert_eq!(redacted.mcp_startup_policy, authored.mcp_startup_policy);
    let wire = serde_json::to_value(redacted).unwrap();
    assert_eq!(wire["mcp_startup_policy"]["wait_timeout_seconds"], 23.5);
}

#[test]
fn source_durations_round_trip_at_millisecond_precision() {
    for (seconds, millis) in [("0.001", 1), ("0.5", 500), ("1.001", 1001), ("30", 30_000)] {
        let source = format!(
            "[model_timeout_policy]\nresponse_start_timeout_seconds = {seconds}\n[tool_deadline_policy.idle_liveness_seconds]\nmode = 'window'\nseconds = {seconds}"
        );
        let layer = parse(&source);
        assert_eq!(parse(&crate::toml_authoring::write(&layer).unwrap()), layer);
        let config = layer.resolve().unwrap();
        assert_eq!(
            config
                .model_timeout_policy
                .to_policy()
                .unwrap()
                .response_start_timeout,
            std::time::Duration::from_millis(millis)
        );
        assert_eq!(
            config
                .tool_deadline_policy
                .to_policy()
                .unwrap()
                .idle_liveness,
            Some(std::time::Duration::from_millis(millis))
        );
    }
    for field in [
        "model_timeout_policy.stream_idle_timeout_seconds",
        "tool_deadline_policy.idle_liveness_seconds.seconds",
        "app_server.shutdown_deadline_seconds",
    ] {
        for input in ["0.50000000000000001", "0.0001", "-1", "18446744073709552"] {
            let error = crate::toml_authoring::parse::<RuntimeLayer>(
                format!("{field} = {input}").as_bytes(),
            )
            .unwrap_err();
            assert!(error.contains(field), "{error}");
        }
    }
}

#[test]
fn mcp_startup_policy_rejects_nonpositive_or_unrepresentable_values() {
    for value in ["-1", "0.0001", "18446744073709552", "'15000'", "true"] {
        let text = format!("[mcp_startup_policy]\nwait_timeout_seconds = {value}");
        assert!(
            crate::toml_authoring::parse::<RuntimeLayer>(text.as_bytes()).is_err(),
            "{value}"
        );
    }
    let (zero, _) = effective(
        "[agent.model]\nmodel = 'p/model'",
        "[mcp_startup_policy]\nwait_timeout_seconds = 0",
    );
    let error = zero.validate_authored().unwrap_err();
    assert_eq!(error.field, "mcp_startup_policy");
    assert!(error.error.to_string().contains("must be positive"));
    let receipt = tokio::time::Instant::now();
    assert_eq!(
        McpStartupPolicyDocument::default()
            .deadline_from(receipt)
            .unwrap(),
        receipt + std::time::Duration::from_secs(15)
    );
}

#[test]
fn mcp_startup_policy_checks_the_absolute_clock_range() {
    let receipt = std::time::Instant::now();
    let (mut valid, mut invalid) = (0, u64::MAX);
    while invalid - valid > 1 {
        let seconds = valid + (invalid - valid) / 2;
        if receipt
            .checked_add(std::time::Duration::from_secs(seconds))
            .is_some()
        {
            valid = seconds;
        } else {
            invalid = seconds;
        }
    }
    let last = receipt
        .checked_add(std::time::Duration::from_secs(valid))
        .unwrap();
    assert!(
        McpStartupPolicyDocument::default()
            .deadline_from(tokio::time::Instant::from_std(last))
            .is_err()
    );
}

#[test]
fn native_entries_inherit_by_key_and_source_policies_replace_as_units() {
    use crate::capabilities::selection::{CodeMode, SourceExposure};
    let lower = r#"
[agent.model]
model = "chosen"
[agent.tools]
mode = "code_only"
native = {read = "direct", bash = "disabled", todo = "direct"}
[agent.tools.sources.docs]
exposure = "code_mode"
selection = "all"
tool_exposure = {fetch = "direct"}
"#;
    let (upper, origins) = effective(
        lower,
        r#"
[agent.tools.native]
todo = "disabled"
[agent.tools.sources.docs]
exposure = "direct"
selection = ["list"]
"#,
    );
    let tools = &upper.agent.tools;
    assert_eq!(tools.mode, CodeMode::CodeOnly);
    assert_eq!(tools.native["read"], SourceExposure::Direct);
    assert_eq!(tools.native["todo"], SourceExposure::Disabled);
    assert!(matches!(
        origins["agent.tools.native.todo"],
        Origin::Workspace { .. }
    ));
    assert!(matches!(
        origins["agent.tools.native.read"],
        Origin::User { .. }
    ));
    assert!(
        tools
            .sources
            .values()
            .next()
            .unwrap()
            .tool_exposure
            .is_empty()
    );
    assert!(upper.extension_composition().todo().is_none());
    let (restored, _) = effective(lower, "[agent.tools.native]");
    assert!(restored.extension_composition().todo().is_some());
}

#[test]
fn obsolete_native_and_mcp_execution_overlays_are_rejected() {
    for text in [
        "[native_tools.bash]\nexecution = 'background_only'",
        "[native_tools]",
        "native_tools = {}",
        "[mcp_tool_policies.docs]\nexecution = 'foreground_only'",
        "mcp_tool_policies = {}",
    ] {
        assert!(
            crate::toml_authoring::parse::<RuntimeLayer>(text.as_bytes()).is_err(),
            "obsolete execution authoring must fail: {text}"
        );
    }
}

#[test]
fn empty_identity_maps_do_not_erase_unmentioned_identities() {
    let (config, _) = effective(LOWER, "[environment]");
    assert_eq!(config.environment["A"], "lower");
    assert_eq!(config.environment["B"], "retained");
    let (config, _) = effective(LOWER, "[environment]\nA = ''");
    assert_eq!(config.environment["A"], "");
    assert_eq!(config.environment["B"], "retained");
}

#[test]
fn mcp_destination_replacement_drops_lower_secrets_and_headers() {
    let (config, _) = effective(
        &format!("{LOWER}\n[agent.tools.sources.docs]\nexposure = 'direct'\nselection = 'all'"),
        "",
    );
    assert_eq!(
        serde_json::to_value(&config.agent.tools).unwrap()["sources"]["docs"],
        serde_json::json!({"exposure": "direct", "selection": "all"})
    );
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("user/.agents");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(workspace.join(".agents")).unwrap();
    std::fs::write(user.join("mcp.toml"), "[mcp_servers.docs]\nurl = 'https://lower.example/mcp'\nheaders = { Accept = 'lower' }\nsensitive_headers = { Authorization = '$LOWER_TOKEN' }").unwrap();
    std::fs::write(
        workspace.join(".agents/mcp.toml"),
        "[mcp_servers.docs]\nurl = 'https://upper.example/mcp'",
    )
    .unwrap();
    let catalog = crate::local_runtime::mcp_resources::load(&user, Some(&workspace));
    let server = catalog.definitions[&crate::runtime::identity::McpServerId::new("docs")]
        .as_ref()
        .unwrap()
        .clone()
        .resolve();
    assert_eq!(server.url.as_deref(), Some("https://upper.example/mcp"));
    assert!(server.headers.is_empty());
    assert!(server.sensitive_headers.is_empty());
}

#[test]
fn enabled_workflows_accumulate_across_scopes() {
    let (config, origins) = effective(
        "[agent]\nworkflows = [\"daily\", \"shared\"]\n",
        "[agent]\nworkflows = [\"shared\", \"local\"]\n",
    );
    assert_eq!(
        config
            .agent
            .workflows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["daily", "shared", "local"]
    );
    assert_eq!(origins["agent.workflows"], workspace());
    let (config, _) = effective(
        "[agent]\nworkflows = [\"daily\"]\n",
        "[agent]\nworkflows = []\n",
    );
    assert_eq!(
        config.agent.workflows.len(),
        1,
        "a Workspace never disables a Global Workflow"
    );
}

#[test]
fn workspace_cannot_raise_permission_or_reenable_disabled_tools() {
    use crate::capabilities::selection::SourceExposure;
    use crate::runtime::ApprovalMode;
    let project = "approval_mode = 'full_access'\n[agent.tools.native]\nedit = 'direct'";
    for (value, mode) in [
        ("", ApprovalMode::Plan),
        ("approval_mode = 'plan'", ApprovalMode::Plan),
        ("approval_mode = 'automatic'", ApprovalMode::Automatic),
    ] {
        let (config, origins) = effective(
            &format!("{value}\n{LOWER}\n[agent.tools.native]\nedit = 'disabled'"),
            project,
        );
        assert_eq!(config.approval_mode, mode);
        assert_eq!(config.agent.tools.native["edit"], SourceExposure::Disabled);
        assert!(matches!(
            origins["agent.tools.native.edit"],
            Origin::User { .. }
        ));
        assert!(!matches!(
            origins["approval_mode"],
            Origin::Workspace { .. }
        ));
    }
}
