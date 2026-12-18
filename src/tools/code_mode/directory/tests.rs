use super::*;
use crate::runtime::CancellationSignal;
use crate::runtime::identity::{McpServerId, ToolId};
use crate::runtime::types::CancellationReason;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::types::{ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolReplayPolicy};
use serde_json::json;

struct NeverExecute;

impl ToolExecutor for NeverExecute {
    fn start<'a>(
        &'a self,
        _: ToolInvocation,
        _: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        panic!("discovery and resolution must never execute a tool")
    }

    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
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

async fn ask(directory: &Directory, method: Discovery, args: Vec<Value>) -> Value {
    directory.discover(method, args, &cancel()).await.unwrap()
}

#[tokio::test]
async fn api_golden_tool_namespace_multi_query_and_self_contained_description() {
    let schema = json!({"type":"object", "properties": {"id":{"type":"string", "description":"Goal ID."},"done":{"type":"boolean"}}, "required":["id"]});
    let directory = directory([registration(
        "get_goal",
        "Inspect a goal. Returns its state.",
        schema,
    )]);
    let signature = "// Inspect a goal. Returns its state.\ntools.get_goal(args: { id: string /* Goal ID */; done?: boolean }): Promise<unknown>;";
    let block = format!("// goal\n{signature}");
    for query in [
        json!("goal"),
        json!("Goal.GetGoal"),
        json!("get_goal"),
        json!({"namespace":"goal"}),
        json!({"namespace":"goal", "query":"state"}),
    ] {
        assert_eq!(ask(&directory, Discovery::Api, vec![query]).await, block);
    }
    assert_eq!(
        ask(
            &directory,
            Discovery::Api,
            vec![json!(["goal", "get_goal"]), json!("get-goal")]
        )
        .await,
        format!("{block}\n\n{signature}\n\n{signature}")
    );
    assert_eq!(
        ask(
            &directory,
            Discovery::DescribeNamespace,
            vec![json!("Goal")]
        )
        .await,
        json!({"name":"goal", "description":"Manage the active conversation goal.", "tools":["get_goal"]})
    );
    let sample = "Inspect a goal. Returns its state.\n\ncodemode tool declaration:\n```ts\ndeclare const tools: { get_goal(args: {\n  done?: boolean;\n  // Goal ID.\n  id: string;\n}): Promise<unknown>; };\n```";
    assert_eq!(
        ask(
            &directory,
            Discovery::DescribeTool,
            vec![json!("goal.get_goal")]
        )
        .await,
        sample
    );
    for method in [Discovery::DescribeTool, Discovery::DescribeNamespace] {
        assert_eq!(
            ask(&directory, method, vec![json!("absent")]).await,
            Value::Null
        );
    }
}

#[tokio::test]
async fn api_golden_search_defaults_overview_and_options() {
    let directory = directory((0..10).map(|i| {
        registration(
            &format!("lookup_{i}"),
            "Inspect tickets.",
            json!({"type":"object","properties":{}}),
        )
    }));
    let expected = "// best matches for \"tickets\"\n// Inspect tickets.\ntools.lookup_0(args: {}): Promise<unknown>;\n// Inspect tickets.\ntools.lookup_1(args: {}): Promise<unknown>;\nlookup_2() — Inspect tickets.\nlookup_3() — Inspect tickets.\nlookup_4() — Inspect tickets.\nlookup_5() — Inspect tickets.\n// full signatures: api(\"<name>\")";
    assert_eq!(
        ask(&directory, Discovery::Api, vec![json!({"query":"tickets"})]).await,
        expected
    );
    assert_eq!(
        ask(&directory, Discovery::Api, vec![json!("tickets")]).await,
        format!("// no namespace or tool named \"tickets\"; searching instead\n\n{expected}")
    );
    assert_eq!(
        ask(&directory, Discovery::SearchTools, vec![json!("ticket")])
            .await
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(
        ask(
            &directory,
            Discovery::SearchTools,
            vec![json!("tickets"), json!({"limit":1})]
        )
        .await
        .as_array()
        .unwrap()
        .len(),
        1
    );
    for options in [
        json!({"limit":0}),
        json!({"limit":2.5}),
        json!({"namespace":true}),
    ] {
        assert_eq!(
            directory
                .discover(Discovery::SearchTools, vec![json!("q"), options], &cancel())
                .await
                .unwrap_err()
                .code,
            "invalid_arguments"
        );
    }
    let big = super::tests::directory((0..3).map(|i| {
        let mut tool = remote("docs", &format!("lookup_{i}"));
        tool.definition.description = "z".repeat(2500);
        tool
    }));
    assert_eq!(
        ask(&big, Discovery::Api, vec![json!("docs")]).await,
        "// mcp__docs\n// 3 tools, called as tools.mcp__docs__<name>(args). Signatures, several names at once: api(\"lookup_0\", \"lookup_1\"); search: api({ query: \"what you want to do\", namespace: \"mcp__docs\" }).\nlookup_0, lookup_1, lookup_2"
    );
}

#[tokio::test]
async fn namespace_shorthand_and_plan_resolve_the_same_admitted_registration() {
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
        let Some(PlanTarget::Known(plan)) = directory.resolve_plan(&path).unwrap() else {
            panic!("expected a known target")
        };
        let (call, _) = directory.resolve(&path, &cancel()).await.unwrap();
        assert_eq!(plan.definition, call.definition);
        assert!(Arc::ptr_eq(&plan.executor, &call.executor));
        assert_eq!(call.definition.name, expected);
        assert!(
            ask(
                &directory,
                Discovery::DescribeTool,
                vec![json!(path.join("."))]
            )
            .await
            .is_string()
        );
    }
    let all = ask(&directory, Discovery::AllTools, vec![]).await;
    assert_eq!(all.as_array().unwrap().len(), 4);
    assert!(
        all[3]["description"]
            .as_str()
            .unwrap()
            .contains("- Use write only for new files or complete rewrites.")
    );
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
                .resolve_plan(&[forbidden.into()])
                .unwrap()
                .is_none()
        );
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
    use crate::tools::types::ToolCall;

    let schemas: std::collections::BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../../../tests/fixtures/tool-schemas.json")).unwrap();
    assert_eq!(schemas.len(), 29);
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
        ("agent", "list_agents"),
        ("goal", "get_goal"),
        ("scheduler", "schedule_create"),
        ("todo", "todo_write"),
        ("mcp_resources", "read_mcp_resource"),
    ];
    let directory = directory(groups.map(|(_, name)| registration(name, "Member.", json!({}))));
    for (group, name) in groups {
        let namespace = ask(&directory, Discovery::DescribeNamespace, vec![json!(group)]).await;
        assert_eq!(namespace["tools"], json!([name]));
        let signature = ask(&directory, Discovery::Api, vec![json!(group)]).await;
        assert!(
            signature
                .as_str()
                .unwrap()
                .contains(&format!("tools.{name}("))
        );
        let path = [group.to_owned(), name.to_owned()];
        let (registration, _) = directory.resolve(&path, &cancel()).await.unwrap();
        assert_eq!(registration.definition.name, name);
    }
    assert!(
        directory
            .resolve_plan(&["jobs".into(), "job_kill".into()])
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn plugin_resolution_keeps_the_raw_tool_and_qualified_server_identity() {
    use crate::plugins::{
        PluginBindingKey, PluginProvenance, PluginRef, PluginRelease, PluginSourceId,
        PluginSourceScope,
    };
    use crate::tools::types::PluginToolOrigin;

    let binding = PluginBindingKey::try_from("cad".to_owned()).unwrap();
    let mut plugin = registration("allocated_name", "Render an image.", json!({}));
    plugin.definition.origin = ToolOrigin::Mcp {
        server_id: mcp::plugin_registration("cad", "tools"),
        source: None,
        annotations: None,
        plugin: Some(Box::new(PluginToolOrigin {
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
    let entries = ask(&directory, Discovery::AllTools, vec![]).await;
    assert_eq!(entries[0]["name"], name);
    let (call, display) = directory.resolve(&[name.into()], &cancel()).await.unwrap();
    assert_eq!(display.source, "plugin:cad:tools");
    assert_eq!(call.definition.name, "allocated_name");
    assert_eq!(call.definition.source_local_name(), "Render-Image");
    assert!(
        directory
            .resolve_plan(&["allocated_name".into()])
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        directory.resolve_plan(&["RenderImage".into()]),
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
            matches!(directory.resolve_plan(&path), Err(error) if error.code == "ambiguous_name")
        );
        assert!(
            matches!(directory.resolve(&path, &cancel()).await, Err(error) if error.code == "ambiguous_name")
        );
        for method in [Discovery::DescribeTool, Discovery::Api] {
            assert_eq!(
                directory
                    .discover(method, vec![json!("GetIssue")], &cancel())
                    .await
                    .unwrap_err()
                    .code,
                "ambiguous_name"
            );
        }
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
    for (method, args) in [
        (Discovery::AllTools, vec![]),
        (
            Discovery::SearchTools,
            vec![json!("issue"), json!({"limit":1})],
        ),
        (Discovery::Api, vec![json!({"query":"issue", "limit":1})]),
        (Discovery::DescribeTool, vec![json!("one.get-issue")]),
    ] {
        assert_eq!(
            collision
                .discover(method, args, &cancel())
                .await
                .unwrap_err()
                .code,
            "ambiguous_name"
        );
    }
    let nested = directory([remote("one", "part__get"), remote("one__part", "get")]);
    assert!(matches!(
        nested.resolve_plan(&["mcp__one__part__get".into()]),
        Err(error) if error.code == "ambiguous_name"
    ));
    let namespaces = directory([remote("dev-hub", "a"), remote("dev_hub", "b")]);
    let view = namespaces.guidance(&std::collections::BTreeSet::new());
    assert_eq!(view.namespaces, std::collections::BTreeMap::new());
    assert!(view.omitted);
    assert_eq!(
        namespaces
            .discover(
                Discovery::DescribeNamespace,
                vec![json!("dev_hub")],
                &cancel()
            )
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
    let api = ask(&directory, Discovery::Api, vec![json!("snapshot")]).await;
    assert_eq!(
        api,
        "type Options = { projectID?: number /* Filing categories */; next?: unknown; \"tag-list\"?: (\"bug\" | \"task\")[] };\n\n// Screenshot of a window.\ntools.snapshot(args: { settings?: Options }): Promise<unknown>;"
    );
    let sample = ask(&directory, Discovery::DescribeTool, vec![json!("snapshot")]).await;
    assert!(sample.as_str().unwrap().contains("@integer @minimum 1"));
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
        input_schema:json!({"type":"object"}),
        output_schema:Some(json!({"type":"object","properties":{"count":{"$ref":"#/$defs/Amount"}},"required":["count"],"$defs":{"Amount":{"type":"integer"}}})),
    }.programmatic_schema().into());
    let id = prepared.definition.id.clone();
    let mut dir = directory([prepared, remote("docs", "update")]);
    dir.instructions.insert(
        "mcp__docs".into(),
        "Use a ledger for reconciliation.".into(),
    );
    let prompt = dir.guidance(&[&id].into_iter().collect()).render();
    assert!(prompt.contains("- mcp__docs — Use a ledger for reconciliation."));
    assert!(!prompt.contains("count: number"));
    assert!(!prompt.contains("mcp__docs__"));
    let api = ask(
        &dir,
        Discovery::Api,
        vec![json!("docs.fetch"), json!("docs.update")],
    )
    .await;
    let answer = api.as_str().unwrap();
    assert_eq!(answer.matches("Use a ledger").count(), 1);
    assert!(
        answer.contains("count: number")
            && answer.contains("resource_link")
            && answer.contains("mimeType")
    );
    let sample = ask(&dir, Discovery::DescribeTool, vec![json!("docs.fetch")]).await;
    assert!(sample.as_str().unwrap().contains("count: number"));
    let search = ask(&dir, Discovery::SearchTools, vec![json!("ledger update")]).await;
    assert_eq!(search[0]["name"], "mcp__docs__update");
    let scoped = ask(
        &dir,
        Discovery::SearchTools,
        vec![json!("ledger"), json!({"namespace":"docs"})],
    )
    .await;
    assert_eq!(scoped, json!([]));
    let long = "Apply lexical ordering. ".repeat(100);
    dir.instructions
        .insert("mcp__docs".into(), long.clone().into());
    let api = ask(&dir, Discovery::Api, vec![json!("docs")]).await;
    assert!(api.as_str().unwrap().contains("describeNamespace("));
    assert!(!api.as_str().unwrap().contains(&long));
    let ns = ask(&dir, Discovery::DescribeNamespace, vec![json!("docs")]).await;
    assert_eq!(ns["instructions"], long);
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
    assert!(first.contains("omitted") && first.contains("return await api()"));
}

#[test]
fn directory_is_independent_of_member_count_and_schemas() {
    let mut baseline = None;
    for count in [1, 10, 100, 1_000] {
        let mut dir = directory((0..count).map(|i| {
            let mut tool = remote("my-docs", &format!("query_{i}"));
            tool.definition.output_schema = Some(json!({"type":"object","properties":{"nested":{"type":"array","items":{"type":"string","description":"large".repeat(count)}}}}).into());
            tool
        }));
        dir.instructions.insert(
            "mcp__my-docs".into(),
            format!(" Search\n\t documents   {}", "文".repeat(300)).into(),
        );
        let view = dir.guidance(&std::collections::BTreeSet::new());
        assert_eq!(view.namespaces.len(), 1);
        let summary = &view.namespaces["mcp__my_docs"];
        assert!(summary.starts_with("Search documents 文"));
        assert!(summary.len() <= 256 && summary.ends_with('…'));
        assert_eq!(&view, baseline.get_or_insert(view.clone()));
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
    for (name, hint) in [
        ("search", "tools.mcp__docs__search_pages"),
        ("mcp__docs", "api(\"mcp__docs\")"),
    ] {
        let Err(error) = dir.resolve(&[name.into()], &cancel()).await else {
            panic!("unexpected match")
        };
        assert!(error.message.contains(hint), "{}", error.message);
    }
}

#[test]
fn mcp_annotations_apply_to_direct_calls_and_code_mode_plan_checks() {
    use crate::runtime::permission::{
        ExecutionPermissionMode::{Automatic, Plan},
        ResourcePermissionSet, ResourcePermissionValue as Rule,
    };
    use crate::tools::executor::PreflightOutcome;
    use crate::tools::types::{McpToolAnnotations, ToolInvocationId};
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
    let script = prepare(
        &super::super::registration(),
        json!({"code":"return await tools.mcp__notes__lookup({})"}),
    );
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
        let result = super::super::inspect(
            &script,
            &directory([entry]),
            Plan,
            std::path::Path::new("/"),
        );
        assert_eq!(result.is_ok(), admitted, "{rule:?} {destructive}");
    }
}
