use super::*;
use crate::runtime::identity::{McpServerId, ToolId};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolReplayPolicy,
};
use serde_json::json;
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

struct NeverExecute;

impl ToolExecutor for NeverExecute {
    fn start<'a>(
        &'a self,
        _: ToolInvocation,
        _: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        panic!("discovery and resolution must never execute a tool")
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

fn registration(name: &str, description: &str, schema: Value) -> ToolRegistration {
    ToolRegistration::plain(
        ToolDefinition {
            output_schema: None,
            id: ToolId::new(format!("tool-{name}")),
            name: name.into(),
            description: description.into(),
            input_schema: schema.into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        },
        Arc::new(NeverExecute),
    )
}

fn remote(server: &str, name: &str) -> ToolRegistration {
    let mut tool = registration(
        name,
        "Remote tool.",
        json!({"type":"object","properties":{}}),
    );
    tool.definition.origin = ToolOrigin::Mcp {
        server_id: McpServerId::new(server),
        source: None,
        annotations: None,
        plugin: None,
    };
    tool
}

fn directory(tools: impl IntoIterator<Item = ToolRegistration>) -> Directory {
    Directory::new(tools, [], Arc::new(Semaphore::new(1)))
}

fn cancel() -> ExecutionCancellation {
    ExecutionCancellation::detached(CancellationSignal::new(), CancellationReason::UserRequested)
}

async fn search(directory: &Directory, args: Value) -> Value {
    directory.search(&args, &cancel()).await.unwrap()
}

#[tokio::test]
async fn large_agent_catalog_keeps_spawn_discoverable_and_reports_profile_changes() {
    use std::fmt::Write as _;
    let mut roles = String::new();
    for i in 0..40 {
        write!(roles, "\n- role{i}: {}", "例".repeat(160)).unwrap();
    }
    let agent = |roles: &str| {
        directory([registration(
            "agent__spawn",
            &format!("Available agents:{roles}"),
            json!({}),
        )])
    };
    let dir = agent(&roles);
    let first = search(&dir, json!({"namespace":"agent"})).await;
    let signature = first["tools"][0]["signature"].as_str().unwrap();
    assert!(signature.contains("tools.agent__spawn(") && signature.contains("role0:"));
    let second = search(
        &dir,
        json!({"namespace":"agent","offset":first["next_offset"].as_u64().unwrap()}),
    )
    .await;
    assert!(
        second["tools"][0]["signature"]
            .as_str()
            .unwrap()
            .contains("role39:")
    );
    let exact = search(&dir, json!({"query":"agent__spawn"})).await;
    assert_eq!(exact["tools"], first["tools"]);
    let guidance = |dir: &Directory| dir.guidance(&std::collections::BTreeSet::new());
    let before = guidance(&dir);
    let after = guidance(&agent(&roles.replace("role39", "review")));
    assert_eq!(before.render(), after.render());
    assert_ne!(before.contracts, after.contracts);
}

#[tokio::test]
async fn top_level_search_filters_even_small_catalogs_and_advances_over_oversize_entries() {
    let mut huge = remote("docs", "aa");
    huge.definition.description = "文".repeat(8000);
    let dir = directory([
        huge,
        remote("docs", "lookup"),
        remote("docs", "archive"),
        remote("calendar", "lookup"),
    ]);
    for args in [
        json!({}),
        json!({"query":" "}),
        json!({"namespace":""}),
        json!({"query":"a","limit":0}),
        json!({"query":"a","limit":21}),
        json!({"query":"lookup","offset":-1}),
    ] {
        assert!(dir.search(&args, &cancel()).await.is_err());
    }
    let first = search(&dir, json!({"namespace":"mcp__docs","limit":1})).await;
    assert_eq!(first, json!({"tools":[],"oversized":1,"next_offset":1}));
    let second = search(
        &dir,
        json!({"namespace":"mcp__docs","offset":first["next_offset"],"limit":1}),
    )
    .await;
    assert_eq!(second["next_offset"], 2);
    assert_eq!(second["tools"][0]["name"], "mcp__docs__archive");
    let hit = search(&dir, json!({"namespace":"mcp__docs","query":"lookup"})).await;
    assert_eq!(hit["tools"].as_array().unwrap().len(), 1);
    assert_eq!(hit["tools"][0]["name"], "mcp__docs__lookup");
    assert!(
        hit["tools"][0]["signature"]
            .as_str()
            .unwrap()
            .contains("tools.mcp__docs__lookup(")
    );
    assert_eq!(
        search(&dir, json!({"namespace":"mcp__docs","query":"nonsense"})).await,
        json!({"tools":[]})
    );
}

#[tokio::test]
async fn top_level_search_defaults_and_exact_name_priority() {
    let dir = directory(
        (0..30)
            .map(|i| remote("git", &format!("issue_{i}")))
            .chain([remote("git", "issue")]),
    );
    let result = search(&dir, json!({"query":"issue"})).await;
    assert_eq!(result["tools"][0]["name"], "mcp__git__issue");
    assert_eq!(result["next_offset"], 5);
    let listing = search(&dir, json!({"namespace":"mcp__git"})).await;
    assert_eq!(listing["next_offset"], 20);
    let last = search(&dir, json!({"namespace":"mcp__git","offset":20})).await;
    assert_eq!(last["tools"].as_array().unwrap().len(), 11);
    assert!(last.get("next_offset").is_none());
}

#[tokio::test]
async fn namespace_shorthand_resolves_only_admitted_registrations() {
    let mut host = registration("host_fingerprint", "Hosted tool.", json!({}));
    host.definition.origin = ToolOrigin::Host {
        namespace: Some("files".into()),
        name: "scan".into(),
    };
    let mut python = registration("plot", "Chart.", json!({}));
    python.definition.origin = ToolOrigin::ManagedPython {
        package: "data-analysis".into(),
    };
    let directory = directory([
        remote("dev-radius", "Get-Issue"),
        host,
        python,
        registration("write", "Write.", json!({})),
        registration(WORKFLOW_OUTPUT_TOOL_NAME, "Terminal.", json!({})),
        super::super::registration(),
    ]);
    for (path, expected) in [
        (vec!["MCP", "DevRadius", "getIssue"], "Get-Issue"),
        (vec!["mcp__dev_radius__Get_Issue"], "Get-Issue"),
        (vec!["dev-radius", "get_issue"], "Get-Issue"),
        (vec!["get_issue"], "Get-Issue"),
        (vec!["files", "scan"], "host_fingerprint"),
        (vec!["python", "data_analysis", "plot"], "plot"),
        (vec!["WRITE"], "write"),
    ] {
        let path = path.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let (call, _) = directory.resolve(&path, &cancel()).await.unwrap();
        assert_eq!(call.definition.name, expected);
    }
    assert_eq!(directory.catalog().tools.len(), 4);
    for forbidden in [
        WORKFLOW_OUTPUT_TOOL_NAME,
        "codemode",
        "code_mode",
        "glob",
        "read_image",
        "models",
        "host_fingerprint",
    ] {
        assert!(
            directory
                .resolve(&[forbidden.into()], &cancel())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn retired_names_cannot_reach_direct_or_script_dispatch() {
    use crate::runtime::identity::ToolCallId;
    use crate::tools::executor::{PreflightOutcome, ToolRegistry};
    use rustx_transcript::tools::types::ToolCall;

    let schemas: std::collections::BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../../../tests/fixtures/tool-schemas.json")).unwrap();
    assert_eq!(schemas.len(), 32);
    let registry = ToolRegistry::from_registrations(schemas.into_keys().map(|name| {
        if name == super::super::NAME {
            super::super::registration()
        } else {
            registration(
                &name,
                "Current tool.",
                json!({"type":"object","properties":{}}),
            )
        }
    }))
    .unwrap();
    let directory = directory(registry.registrations());
    for name in [
        "glob",
        "read_image",
        "code_mode",
        "ask_user",
        "todo",
        "get_schedule",
        "list_schedules",
        "schedule_command",
        "job_status",
        "job_wait",
        "job_cancel",
    ] {
        let call = ToolCall {
            id: ToolCallId::new("retired"),
            tool_id: ToolId::new(format!("retired-{name}")),
            name: name.into(),
            arguments: json!({}),
            arguments_error: None,
        };
        assert!(
            matches!(
                registry.preflight(&call),
                Ok(PreflightOutcome::Undeclared { .. })
            ),
            "{name}"
        );
        assert!(
            directory.resolve(&[name.into()], &cancel()).await.is_err(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn deferred_groups_expose_only_admitted_members_under_their_real_names() {
    let groups = [
        ("jobs", "job_output"),
        ("agent", "agent__list"),
        ("session", "session__list"),
        ("goal", "get_goal"),
        ("scheduler", "schedule_create"),
        ("todo", "todo_write"),
        ("mcp_resources", "read_mcp_resource"),
    ];
    let directory = directory(groups.map(|(_, name)| registration(name, "Member.", json!({}))));
    for (group, name) in groups {
        let namespace = search(&directory, json!({"namespace":group})).await;
        assert_eq!(namespace["tools"][0]["name"], name);
        assert!(
            namespace["tools"][0]["signature"]
                .as_str()
                .unwrap()
                .contains(&format!("tools.{name}("))
        );
        let path = [name.to_owned()];
        let (registration, _) = directory.resolve(&path, &cancel()).await.unwrap();
        assert_eq!(registration.definition.name, name);
    }
    assert!(
        directory
            .resolve(&["jobs".into(), "job_kill".into()], &cancel())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn plugin_resolution_keeps_the_raw_tool_and_qualified_server_identity() {
    use rustx_declarations::plugins::{
        PluginBindingKey, PluginProvenance, PluginRef, PluginRelease, PluginSourceId,
        PluginSourceScope,
    };
    use rustx_transcript::tools::types::PluginToolOrigin;

    let binding = PluginBindingKey::try_from("cad".to_owned()).unwrap();
    let mut plugin = registration("allocated_name", "Render an image.", json!({}));
    plugin.definition.origin = ToolOrigin::Mcp {
        server_id: mcp::plugin_registration("cad", "tools"),
        source: None,
        annotations: None,
        plugin: Some(Box::new(PluginToolOrigin {
            managed_python: false,
            raw_server: "tools".into(),
            raw_tool: "Render-Image".into(),
            provenance: PluginProvenance {
                binding: binding.clone(),
                reference: PluginRef {
                    source: PluginSourceId {
                        scope: PluginSourceScope::User,
                        authority: "workspace".into(),
                        binding,
                    },
                    name: "cad".into(),
                    release: PluginRelease::Version("1.0.0".into()),
                    refresh: None,
                },
            },
        })),
    };
    let directory = directory([plugin, remote("tools", "Render-Image")]);
    let name = "mcp__plugin_cad_tools__Render_Image";
    let entries = &search(&directory, json!({"query":"Render-Image"})).await["tools"];
    assert_eq!(entries[0]["name"], name);
    let (call, display) = directory.resolve(&[name.into()], &cancel()).await.unwrap();
    assert_eq!(display.source, "plugin:cad:tools");
    assert_eq!(call.definition.name, "allocated_name");
    assert_eq!(call.definition.source_local_name(), "Render-Image");
    assert!(
        directory
            .resolve(&["allocated_name".into()], &cancel())
            .await
            .is_err()
    );
    assert!(matches!(
        directory.resolve(&["RenderImage".into()], &cancel()).await,
        Err(error) if error.code == "ambiguous_name"
    ));
}

#[tokio::test]
async fn collisions_never_dispatch_by_registration_order() {
    let tools = [remote("one", "get-issue"), remote("two", "get_issue")];
    for tools in [tools.clone(), [tools[1].clone(), tools[0].clone()]] {
        let directory = directory(tools);
        let path = ["GetIssue".to_owned()];
        assert!(
            matches!(directory.resolve(&path, &cancel()).await, Err(error) if error.code == "ambiguous_name")
        );
        assert!(
            directory
                .resolve(&["one".into(), "GetIssue".into()], &cancel())
                .await
                .is_ok()
        );
    }
    let collision = directory([remote("one", "get-issue"), remote("one", "get_issue")]);
    assert!(
        collision
            .resolve(&["mcp__one__get_issue".into()], &cancel())
            .await
            .is_err()
    );
    for args in [
        json!({"namespace":"mcp__one"}),
        json!({"query":"issue","limit":1}),
    ] {
        assert_eq!(
            collision.search(&args, &cancel()).await.unwrap_err().code,
            "ambiguous_name"
        );
    }
    let nested = directory([remote("one", "part__get"), remote("one__part", "get")]);
    assert!(matches!(
        nested.resolve(&["mcp__one__part__get".into()], &cancel()).await,
        Err(error) if error.code == "ambiguous_name"
    ));
    let namespaces = directory([remote("dev-hub", "a"), remote("dev_hub", "b")]);
    let view = namespaces.guidance(&std::collections::BTreeSet::new());
    assert_eq!(view.namespaces, std::collections::BTreeMap::new());
    assert!(view.omitted);
    assert_eq!(
        namespaces
            .search(&json!({"namespace":"dev_hub"}), &cancel())
            .await
            .unwrap_err()
            .code,
        "ambiguous_name"
    );
}

#[tokio::test]
async fn bm25_prioritizes_coverage_and_exact_names_and_follows_local_schema_refs() {
    let schema = json!({"type":"object","properties":{"settings":{"$ref":"#/$defs/Search%20Options"}},
        "$defs":{"Search Options":{"title":"Options","type":"object","properties":{
            "projectID":{"type":"integer","minimum":1,"description":"Filing categories."},
            "next":{"$ref":"#/$defs/Search%20Options"},
            "tag-list":{"type":"array","items":{"enum":["bug","task"]}}
        }},"Unused":{"description":"hiddenkeyword"}}});
    let directory = directory([
        registration("window", "window window window", json!({})),
        registration("snapshot", "Screenshot of a window.", schema),
        registration("window_screenshot", "Capture.", json!({})),
        registration(
            "snapshot_archive",
            "Snapshot. A screenshot of a window.",
            json!({}),
        ),
    ]);
    let search = |text: &str| {
        directory
            .catalog()
            .rank(text, None, 10)
            .into_iter()
            .map(|tool| tool.id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(search("window_screenshot")[0], "window_screenshot");
    assert_eq!(search("screenshot window").last(), Some(&"window"));
    assert_eq!(search("snapshot")[0], "snapshot");
    assert_eq!(search("category"), ["snapshot"]);
    assert_eq!(search("project id"), ["snapshot"]);
    assert_eq!(search("the and with hiddenkeyword").len(), 0);
    let answer = self::search(&directory, json!({"query":"snapshot"})).await;
    let signature = answer["tools"][0]["signature"].as_str().unwrap();
    assert!(signature.contains("@integer @minimum 1"), "{signature}");
    assert!(signature.contains("projectID") && signature.contains("tools.snapshot("));
}

#[cfg(feature = "mcp-fixture")]
mod lazy;

#[tokio::test]
async fn only_discovery_includes_output_metadata() {
    let mut prepared = remote("docs", "fetch");
    prepared.definition.output_schema = Some(crate::tools::mcp::CanonicalMcpTool {
        name:"fetch".into(), title:None, icons:vec![], description:"Fetch.".into(),
        annotations: None,
        app_uri: None,
        input_schema:json!({"type":"object"}).into(),
        output_schema:Some(json!({"type":"object","properties":{"count":{"$ref":"#/$defs/Amount"}},"required":["count"],"$defs":{"Amount":{"type":"integer"}}}).into()),
    }.programmatic_schema().into());
    let id = prepared.definition.id.clone();
    let dir = directory([prepared, remote("docs", "update")]);
    let prompt = dir.guidance(&[&id].into_iter().collect()).render();
    assert!(!prompt.contains("count: number") && !prompt.contains("mcp__docs__"));
    let found = search(&dir, json!({"namespace":"mcp__docs","query":"fetch"})).await;
    let signature = found["tools"][0]["signature"].as_str().unwrap();
    assert!(
        signature.contains("count") && signature.contains("structuredContent"),
        "{signature}"
    );
}

#[test]
fn prompt_is_stable_and_points_to_complete_discovery_on_overflow() {
    let entries =
        (0..1000).map(|i| registration(&format!("query_{i}"), "Look up a record.", json!({})));
    let first = directory(entries.clone()).guidance(&std::collections::BTreeSet::new());
    let second = directory(entries.rev()).guidance(&std::collections::BTreeSet::new());
    assert_eq!(first, second);
    let first = first.render();
    assert!(first.len() <= 8192);
    assert!(first.contains("omitted") && first.contains("tool_search"));
}

#[test]
fn required_arguments_change_a_namespace_contract_once_independent_of_order() {
    let view = |required: &[&str]| {
        let mut tool = remote("docs", "lookup");
        tool.definition.input_schema=json!({"type":"object","properties":{"path":{"type":"string"},"version":{"type":"integer"}},"required":required}).into();
        directory([tool]).guidance(&std::collections::BTreeSet::new())
    };
    let original = view(&["path"]);
    let changed = view(&["path", "version"]);
    assert_eq!(original.render(), changed.render());
    assert_ne!(original.contracts, changed.contracts);
    assert_eq!(changed, view(&["version", "path"]));
}

#[test]
fn directory_is_independent_of_member_count_and_schemas() {
    let mut baseline = None;
    for count in [1, 10, 100, 1_000] {
        let dir = directory((0..count).map(|i| {
            let mut tool = remote("my-docs", &format!("query_{i}"));
            tool.definition.output_schema = Some(json!({"type":"object","properties":{"nested":{"type":"array","items":{"type":"string","description":"large".repeat(count)}}}}).into());
            tool
        }));
        let view = dir.guidance(&std::collections::BTreeSet::new());
        assert_eq!(view.namespaces.len(), 1);
        assert_eq!(&view.render(), baseline.get_or_insert(view.render()));
    }
}

#[test]
fn directory_omits_direct_ungrouped_names() {
    let direct = registration("read", "Read", json!({}));
    let id = direct.definition.id.clone();
    let dir = directory([direct, registration("format-report", "Report", json!({}))]);
    let view = dir.guidance(&[&id].into_iter().collect());
    assert!(
        view.render()
            .ends_with("Other script tools\n- format_report")
    );
    assert_eq!(view.tools.len(), 1);
}

#[tokio::test]
async fn missing_tool_points_to_admitted_tools_and_namespace_discovery() {
    let dir = directory([remote("docs", "search_pages")]);
    for (name, hint) in [("search", "tool_search"), ("mcp__docs", "tool_search")] {
        let Err(error) = dir.resolve(&[name.into()], &cancel()).await else {
            panic!("unexpected match")
        };
        assert!(error.message.contains(hint), "{}", error.message);
    }
}

#[tokio::test]
async fn mcp_annotations_apply_to_direct_and_resolved_script_calls() {
    use crate::tools::executor::PreflightOutcome;
    use rustx_transcript::tools::types::{McpToolAnnotations, ToolInvocationId};
    use {
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{Automatic, Plan},
        rustx_declarations::runtime::permission::resource::{
            ResourcePermissionSet, ResourcePermissionValue as Rule,
        },
    };
    let prepare = |registration: &ToolRegistration, arguments| {
        let PreflightOutcome::Ready(call) = registration
            .prepare_fixed(
                ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("read-notes"),
                },
                &registration.definition,
                &arguments,
            )
            .unwrap()
        else {
            panic!("expected valid arguments")
        };
        call
    };
    for (destructive, rule, automatic, admitted) in [
        (false, Rule::Default, Rule::Allow, true),
        (true, Rule::Default, Rule::Ask, false),
        (false, Rule::Deny, Rule::Deny, false),
        (false, Rule::Ask, Rule::Ask, false),
        (true, Rule::Allow, Rule::Allow, true),
    ] {
        let mut entry =
            remote("notes", "lookup").with_resource_permissions(ResourcePermissionSet {
                plan: rule,
                automatic: rule,
                full_access: rule,
            });
        let ToolOrigin::Mcp { annotations, .. } = &mut entry.definition.origin else {
            unreachable!()
        };
        *annotations = Some(McpToolAnnotations {
            read_only_hint: Some(true),
            open_world_hint: Some(false),
            destructive_hint: Some(destructive),
            idempotent_hint: None,
        });
        let call = prepare(&entry, json!({}));
        assert_eq!(
            crate::tools::invocation::resource_permission(&call, None, Automatic),
            automatic
        );
        let directory = directory([entry]);
        let resolved = directory
            .resolve(&["mcp__notes__lookup".into()], &cancel())
            .await
            .unwrap()
            .0;
        let child = prepare(&resolved, json!({}));
        assert_eq!(
            crate::tools::invocation::resource_permission(&child, None, Automatic),
            automatic
        );
        assert_eq!(
            crate::tools::invocation::resource_permission(&child, None, Plan) == Rule::Allow,
            admitted
        );
    }
}

#[test]
fn pending_policy_respects_exact_denials_before_any_connection() {
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{
        Automatic, FullAccess, Plan,
    };
    use {
        rustx_declarations::runtime::permission::resource::ResourcePermissionSet,
        rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{Allow, Deny},
    };
    let mut binding = McpServerBinding {
        transport: mcp::McpTransportConfig::StreamableHttp {
            endpoint: "https://example.test/".into(),
            headers: std::collections::BTreeMap::new(),
        },
        credentials: crate::credentials::SourceCredentials::default(),
        policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
        selection: None,
        resources: false,
        paused: false,
        plugin: None,
        permissions: Some(ResourcePermissionSet {
            plan: Deny,
            automatic: Allow,
            full_access: Allow,
        }),
        tool_permissions: [
            (
                "hidden".into(),
                ResourcePermissionSet {
                    plan: Deny,
                    automatic: Deny,
                    full_access: Deny,
                },
            ),
            (
                "inspect".into(),
                ResourcePermissionSet {
                    plan: Allow,
                    automatic: Allow,
                    full_access: Allow,
                },
            ),
        ]
        .into(),
    };
    let mut policy = SourcePolicyDocument::direct(SourceToolSelection::All);
    policy.restrict_to_code();
    for mode in [Plan, Automatic, FullAccess] {
        let visible = permitted_policy(&policy, &binding, mode).unwrap();
        assert!(visible.selection.contains("inspect"));
        assert_eq!(visible.selection.contains("other"), mode != Plan);
        assert!(
            !visible.selection.contains("hidden")
                || visible.exposure_for("hidden") == SourceExposure::Disabled
        );
    }
    policy.selection = SourceToolSelection::exact(vec!["hidden".into()]).unwrap();
    assert!(permitted_policy(&policy, &binding, FullAccess).is_none());
    policy.selection = SourceToolSelection::All;
    binding.paused = true;
    assert!(permitted_policy(&policy, &binding, FullAccess).is_none());
}

#[tokio::test]
async fn advertised_names_preserve_method_and_server_boundaries() {
    let dir = directory([
        remote("docs", "admin__stats"),
        remote("docs__admin", "STATS"),
        remote("docs", "_count"),
        remote("docs", "count"),
    ]);
    let result = search(&dir, json!({"namespace":"mcp__docs"})).await;
    let names = result["tools"].as_array().unwrap();
    assert_eq!(names.len(), 3);
    for tool in names {
        let name = tool["name"].as_str().unwrap();
        let (call, _) = dir.resolve(&[name.into()], &cancel()).await.unwrap();
        assert_eq!(
            call.definition.name,
            name.strip_prefix("mcp__docs__").unwrap()
        );
        assert!(
            dir.correction(name)
                .unwrap()
                .contains(&format!("tools.{name}("))
        );
    }
    let restricted = directory([remote("docs", "count")]);
    assert!(restricted.correction("mcp__docs___count").is_none());
}

#[tokio::test]
async fn exact_method_names_survive_stop_word_filtering() {
    let dir = directory([remote("lights", "on"), remote("lights", "off")]);
    let result = search(&dir, json!({"namespace":"mcp__lights","query":"on"})).await;
    assert_eq!(result["tools"][0]["name"], "mcp__lights__on");
}

#[tokio::test]
async fn session_methods_expose_only_typed_peer_calls_and_validate_boundaries() {
    let dir = directory(
        crate::tools::native::session::definitions()
            .map(|tool| ToolRegistration::plain(tool, Arc::new(NeverExecute))),
    );
    let hits = search(&dir, json!({"namespace":"session"})).await;
    let tools = hits["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    for (tool, name, fields) in [
        (
            &tools[0],
            "session__answer",
            ["entries?", "answers", "author", "truncated?"],
        ),
        (
            &tools[1],
            "session__list",
            ["cursor?", "sessions", "may", "next?"],
        ),
        (
            &tools[2],
            "session__send",
            ["message", "steer?", "message_id", "reply"],
        ),
    ] {
        assert_eq!(tool["name"], name);
        let signature = tool["signature"].as_str().unwrap();
        for field in fields {
            assert!(signature.contains(field), "{signature}");
        }
        assert!(!signature.contains("Promise<unknown>"));
    }
    assert_eq!(
        search(&dir, json!({"namespace":"fleet"})).await,
        json!({"tools":[]})
    );
    let (answer, _) = dir
        .resolve(&["session__answer".into()], &cancel())
        .await
        .unwrap();
    for entries in [json!(1), json!(100)] {
        answer
            .validated_arguments(&json!({"session_id":"known","entries":entries}))
            .unwrap();
    }
    for entries in [json!(0), json!(101), json!(1.5), json!("1"), Value::Null] {
        assert!(
            answer
                .validated_arguments(&json!({"session_id":"known","entries":entries}))
                .is_err()
        );
    }
    let (send, _) = dir
        .resolve(&["session__send".into()], &cancel())
        .await
        .unwrap();
    for field in ["sender", "operation_id", "grant", "wait", "target", "steer"] {
        assert!(
            send.validated_arguments(
                &json!({"session_id":"known","message":"hi",(field):"forged"})
            )
            .is_err()
        );
    }
}
