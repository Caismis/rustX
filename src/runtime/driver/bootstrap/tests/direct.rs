use super::*;
use crate::scripted_suites::support::fake::{ScriptedCall, tool_call_events};
use rustx_declarations::capabilities::selection::CodeMode;
use serde_json::{Value, json};
use {
    rustx_declarations::model::protocol::ModelProtocol, rustx_model::event::ModelEvent,
    rustx_model::types::ModelRequest, rustx_transcript::model::finish::ModelFinishReason,
};

fn call(
    id: &'static str,
    name: &'static str,
    tool_id: &'static str,
    arguments: Value,
) -> Vec<FakeStep> {
    let mut script = vec![FakeStep::Emit(ModelEvent::Started)];
    script.extend(
        tool_call_events(
            0,
            &ScriptedCall {
                id,
                tool_id,
                name,
                arguments,
            },
        )
        .into_iter()
        .map(FakeStep::Emit),
    );
    script.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    script
}

fn transient() -> Vec<FakeStep> {
    use rustx_model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
    vec![FakeStep::Emit(ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::Transport,
            message: "transient".into(),
            retry_disposition: ModelRetryDisposition::Transient,
            retry_after_ms: Some(1),
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    })]
}

async fn assert_wire_prefix(requests: &[ModelRequest]) {
    use crate::model::gateway_tests::capture_bodies;
    use sha2::{Digest, Sha256};
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let bodies = capture_bodies(protocol, requests).await;
        assert_eq!(bodies.len(), requests.len());
        let history = if protocol == ModelProtocol::OpenAiResponses {
            "input"
        } else {
            "messages"
        };
        let initial = &bodies[0];
        let tools = &initial["tools"];
        assert!(
            tools
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "codemode" || tool["function"]["name"] == "codemode")
        );
        let mut previous = &[][..];
        for (index, body) in bodies.iter().enumerate() {
            assert_eq!(body["tools"], *tools);
            let prompt = |value: &Value| match protocol {
                ModelProtocol::OpenAiChatCompletions => value["messages"][0].clone(),
                ModelProtocol::OpenAiResponses => value["instructions"].clone(),
                ModelProtocol::AnthropicMessages => value["system"].clone(),
            };
            let system = prompt(body);
            assert!(!system.is_null());
            assert_eq!(system, prompt(initial));
            let items = body[history].as_array().unwrap();
            assert!(
                items.starts_with(previous),
                "{protocol:?} request {index} lost replay history"
            );
            let digest =
                |value: &Value| format!("{:x}", Sha256::digest(serde_json::to_vec(value).unwrap()));
            eprintln!(
                "{}",
                json!({"protocol":protocol,"request":index,"prompt_sha256":digest(&system),"tools_sha256":digest(tools),"shared_items":previous.len(),"items":items.len()})
            );
            previous = items;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_addition_waits_through_reopen_retry_and_guessed_calls_until_compaction() {
    let directory = tempfile::tempdir().unwrap();
    let skills = directory.path().join("workspace/.agents/skills");
    std::fs::create_dir_all(skills.join("sample")).unwrap();
    std::fs::write(
        skills.join("sample/SKILL.md"),
        "---\nname: sample\ndescription: Read an example\n---\nPRIVATE_BODY\n",
    )
    .unwrap();
    let mut requests = Vec::new();
    for step in 0..4 {
        let scripts = match step {
            1 => vec![
                transient(),
                call(
                    "guess",
                    "read",
                    "tool-read",
                    json!({"path":".agents/skills/sample/SKILL.md"}),
                ),
                one_turn_script(),
            ],
            2 => vec![one_turn_script(), summary_turn_script("refresh")],
            _ => vec![one_turn_script()],
        };
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            scripts,
            (step != 0).then(|| with_native_read(ToolRegistry::new())),
            None,
            HeadlessRuntimeOptions {
                skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
                    skills.clone(),
                ),
                ..Default::default()
            },
        )
        .await;
        runtime.activate();
        runtime
            .submit_inbound(text_content(&"test declarations ".repeat(64)))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let turns = model.requests();
        assert_eq!(turns.len(), if step == 1 { 3 } else { 1 });
        let current = &turns[0];
        assert_eq!(current.tools.iter().any(|t| t.name == "read"), step == 3);
        let prompt = &current.effective_system_prompt;
        assert_eq!(prompt.contains("sample/SKILL.md"), step == 3);
        assert_eq!(prompt.contains("Use the read tool to load"), step == 3);
        assert!(!prompt.contains("tool_search to find an available file reader"));
        if step == 1 {
            assert_eq!(turns[0].messages, turns[1].messages);
            let visible = serde_json::to_string(&turns[2].messages).unwrap();
            assert!(visible.contains("No call was made") && visible.contains("tools.read(args)"));
            assert!(visible.contains("Added script tool read"));
            assert!(visible.contains("Use tool_search to find a reader for matching skills."));
            assert!(visible.contains("sample/SKILL.md"));
            assert!(!visible.contains("PRIVATE_BODY"));
        }
        if step < 3 {
            requests.extend(turns);
        }
        if step == 2 {
            runtime.compact_context(None, None).await.unwrap();
            assert!(
                runtime
                    .inner
                    .store
                    .direct_declarations()
                    .unwrap()
                    .unwrap()
                    .tools
                    .iter()
                    .any(|t| t.name == "read")
            );
        }
        runtime.shutdown().await.unwrap();
    }
    assert_wire_prefix(&requests).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_withdrawal_preserves_slots_until_mode_change() {
    let directory = tempfile::tempdir().unwrap();
    for (mode, read, expected) in [
        (CodeMode::Direct, false, false),
        (CodeMode::Direct, true, false),
        (CodeMode::Direct, false, false),
        (CodeMode::Hybrid, true, true),
        (CodeMode::Hybrid, false, true),
        (CodeMode::Hybrid, true, true),
    ] {
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            vec![one_turn_script()],
            read.then(|| with_native_read(ToolRegistry::new())),
            None,
            HeadlessRuntimeOptions {
                tool_mode: mode,
                ..Default::default()
            },
        )
        .await;
        runtime.activate();
        runtime
            .submit_inbound(text_content("check declarations"))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let request = &model.requests()[0];
        assert_eq!(request.tools.iter().any(|t| t.name == "read"), expected);
        assert_eq!(
            request.tools.iter().any(|t| t.name == "codemode"),
            mode == CodeMode::Hybrid
        );
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_schema_replacement_rejects_old_arguments_without_exposing_pending_additions() {
    let directory = tempfile::tempdir().unwrap();
    for field in ["old", "new"] {
        let mut definition = crate::scripted_suites::common::tool("read", "tool-read");
        definition.input_schema = json!({"type":"object","properties":{(field):{"type":"string"}},"required":[field],"additionalProperties":false}).into();
        let reader = FakeTool::new(definition, success_result("current"));
        let calls = reader.calls();
        let mut registry = ToolRegistry::new();
        reader.register(&mut registry);
        let mut scripts = Vec::new();
        if field == "new" {
            FakeTool::new(
                crate::scripted_suites::common::tool("ls", "tool-ls"),
                success_result("pending"),
            )
            .register(&mut registry);
            scripts.push(call("stale", "read", "tool-read", json!({"old":"file"})));
            scripts.push(call("current", "read", "tool-read", json!({"new":"file"})));
        }
        scripts.push(one_turn_script());
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            scripts,
            Some(registry),
            None,
            HeadlessRuntimeOptions::default(),
        )
        .await;
        runtime.activate();
        runtime.submit_inbound(text_content("read")).await.unwrap();
        await_settled_ledger(&runtime, 0).await;
        for request in model.requests() {
            let reader = request.tools.iter().find(|t| t.name == "read").unwrap();
            assert_eq!(reader.input_schema["required"], json!([field]));
            assert!(!request.tools.iter().any(|t| t.name == "ls"));
        }
        if field == "new" {
            assert_eq!(calls.borrow().len(), 1);
            assert_eq!(calls.borrow()[0].arguments, json!({"new":"file"}));
        }
        runtime.shutdown().await.unwrap();
    }
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_mode_targeted_discovery_preserves_adapter_prefix_and_global_search() {
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    use rustx_declarations::capabilities::selection::{
        SourceExposure, SourcePolicyDocument, SourceToolSelection,
    };
    let directory = tempfile::tempdir().unwrap();
    let peer = HttpFixture::start(HttpFixtureControl::new()).await;
    let mut requests = Vec::new();
    for task in ["global", "named"] {
        let named = task == "named";
        let args = if named {
            json!({"namespace":"mcp__fixture","query":"echo"})
        } else {
            json!({"query":"echo"})
        };
        let lookup = call(
            task,
            "tool_search",
            crate::tools::code_mode::SEARCH_ID,
            args,
        );
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            vec![lookup, one_turn_script()],
            named.then(|| {
                let mut registry = ToolRegistry::new();
                FakeTool::new(
                    crate::scripted_suites::common::tool("read", "tool-read"),
                    success_result("script-only-receipt"),
                )
                .register(&mut registry);
                registry
            }),
            None,
            HeadlessRuntimeOptions {
                mcp_servers: [(
                    crate::runtime::identity::McpServerId::new("fixture"),
                    peer.binding(),
                )]
                .into(),
                source_policy: SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: SourceToolSelection::All,
                    resources: None,
                    resume_code_mode: false,
                    resume_code_tools: std::collections::BTreeSet::new(),
                    tool_exposure: std::collections::BTreeMap::new(),
                },
                ..HeadlessRuntimeOptions::default()
            },
        )
        .await;
        runtime.activate();
        assert_eq!(peer.control.catalog_reads(), 0);
        runtime.submit_inbound(text_content(task)).await.unwrap();
        await_settled_ledger(&runtime, 0).await;
        assert_eq!(peer.control.catalog_reads(), u32::from(named));
        let turns = model.requests();
        assert_eq!(turns.len(), 2);
        assert!(!turns[0].tools.iter().any(|tool| tool.name == "read"));
        requests.extend(turns);
        runtime.shutdown().await.unwrap();
    }
    let result = serde_json::to_string(&requests[3].messages).unwrap();
    let echo = peer.control.echo().replace('-', "_");
    let first = serde_json::to_string(&requests[1].messages).unwrap();
    assert!(first.contains("pending") && !first.contains(&echo));
    assert!(
        result.contains(&echo) && !result.contains("fixture vocabulary"),
        "{result}"
    );
    assert_eq!(peer.control.accepted_calls(), 0);
    assert_wire_prefix(&requests).await;
    peer.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_mode_correction_reaches_the_next_request_without_repeating_work() {
    let directory = tempfile::tempdir().unwrap();
    let reader = FakeTool::new(
        crate::scripted_suites::common::tool("read", "tool-read"),
        success_result("saved-result"),
    );
    let calls = reader.calls();
    let mut registry = ToolRegistry::new();
    reader.register(&mut registry);
    let script = |id, code: &str| {
        call(
            id,
            "codemode",
            rustx_transcript::tools::types::CODE_MODE_TOOL_ID,
            json!({"code": code}),
        )
    };
    let (runtime, model) = headless_runtime_with_options(
        &directory,
        vec![
            script(
                "bad-output",
                "const out = await tools.read({});\nemit(out);",
            ),
            script(
                "partial",
                "text(await tools.read({}));\nthrow new Error('format failed');",
            ),
            script("no-call", "throw new TypeError('invalid format');"),
            one_turn_script(),
        ],
        Some(registry),
        None,
        HeadlessRuntimeOptions::default(),
    )
    .await;
    runtime.activate();
    runtime
        .submit_inbound(text_content("read once"))
        .await
        .unwrap();
    await_settled_ledger(&runtime, 0).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    let response = |index: usize| {
        let result = requests[index]
            .messages
            .iter()
            .rev()
            .find_map(|message| match message.as_canonical()? {
                rustx_transcript::message::types::MessageBlock::Tool(tool) => Some(&tool.result),
                _ => None,
            })
            .expect("tool result in the next model request");
        serde_json::to_string(result).unwrap()
    };
    let rejected = response(1);
    assert!(
        rejected.contains("No tool calls were made")
            && rejected.contains("text(value)")
            && rejected.contains("codemode.js:2:1"),
        "{rejected}"
    );
    let partial = response(2);
    for hint in [
        "Error: format failed",
        "codemode.js:2:",
        "saved-result",
        "read completed",
        "Do not repeat completed actions",
    ] {
        assert!(partial.contains(hint), "{partial}");
    }
    let failed = response(3);
    assert!(
        failed.contains("No tool calls were made") && !failed.contains("external effects"),
        "{failed}"
    );
    assert_eq!(calls.borrow().len(), 1);
    runtime.shutdown().await.unwrap();
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn provider_menu_and_first_lookup_are_bounded_across_catalog_sizes() {
    use crate::model::gateway_tests::capture_bodies;
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    use rustx_declarations::capabilities::selection::{SourceExposure, SourcePolicyDocument};
    struct FixedClock;
    impl crate::context::AgentStatusClock for FixedClock {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            chrono::DateTime::UNIX_EPOCH
        }
    }

    let workspace = tempfile::tempdir().unwrap();
    let mut previous = Vec::new();
    for count in [1, 1000] {
        let mut control = HttpFixtureControl::new();
        control.paginated_tools = Some(count);
        let peer = HttpFixture::start(control).await;
        let lookup = call(
            "lookup",
            "tool_search",
            crate::tools::code_mode::SEARCH_ID,
            json!({"namespace":"mcp__fixture","query":"tool_00000","limit":1}),
        );
        let mut policy = SourcePolicyDocument::DIRECT_ALL;
        policy.exposure = SourceExposure::CodeMode;
        let directory = tempfile::tempdir_in(workspace.path()).unwrap();
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            vec![lookup, one_turn_script()],
            None,
            None,
            HeadlessRuntimeOptions {
                mcp_servers: [(
                    crate::runtime::identity::McpServerId::new("fixture"),
                    peer.binding(),
                )]
                .into(),
                source_policy: policy,
                status_engine: crate::context::AgentStatusEngine::new(
                    crate::context::AgentStatusConfig::default(),
                    std::sync::Arc::new(FixedClock),
                ),
                ..HeadlessRuntimeOptions::default()
            },
        )
        .await;
        runtime.activate();
        assert_eq!(peer.control.catalog_reads(), 0);
        runtime
            .submit_inbound(text_content("Locate tool_00000"))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let requests = model.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(peer.control.accepted_calls(), 0);
        assert_eq!(peer.control.catalog_reads() as usize, count.div_ceil(16));
        for (index, protocol) in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ]
        .into_iter()
        .enumerate()
        {
            let bodies = capture_bodies(protocol, &requests).await;
            let first = &bodies[0];
            let system = match protocol {
                ModelProtocol::OpenAiChatCompletions => &first["messages"][0],
                ModelProtocol::OpenAiResponses => &first["instructions"],
                ModelProtocol::AnthropicMessages => &first["system"],
            };
            let size = |v: &Value| serde_json::to_vec(v).unwrap().len();
            let tools = &first["tools"];
            assert_eq!(tools, &bodies[1]["tools"]);
            assert!(!system.to_string().contains("tool_00000"));
            assert!(!tools.to_string().contains("tool_00000"));
            assert!(bodies[1].to_string().contains("mcp__fixture__tool_00000"));
            let normalized = first
                .to_string()
                .replace(directory.path().to_str().unwrap(), "<FIXTURE>");
            let summary = (normalized, size(system), size(first));
            if count == 1 {
                previous.push(summary);
            } else {
                assert_eq!(summary, previous[index]);
            }
            eprintln!(
                "{}",
                json!({"protocol":protocol,"methods":count,"system_bytes":size(system),"tools_bytes":size(tools),"input_bytes":size(first),"follow_up_bytes":size(&bodies[1]),"requests":requests.len(),"business_calls":peer.control.accepted_calls()})
            );
        }
        runtime.shutdown().await.unwrap();
        peer.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_direct_slot_never_authorizes_a_withdrawn_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut prefix = None;
    for step in 0..4 {
        let mut scripts = Vec::new();
        if step == 1 {
            scripts.push(call(
                "revoked",
                "read",
                "tool-read",
                json!({"path":"secret"}),
            ));
        }
        scripts.push(one_turn_script());
        let (runtime, model) = headless_runtime_with_options(
            &dir,
            scripts,
            matches!(step, 0 | 3).then(|| with_native_read(ToolRegistry::new())),
            None,
            HeadlessRuntimeOptions {
                tool_mode: CodeMode::Direct,
                ..Default::default()
            },
        )
        .await;
        runtime.activate();
        runtime
            .submit_inbound(text_content("inspect direct tools"))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let requests = model.requests();
        let request = requests.last().unwrap();
        assert!(request.tools.iter().any(|tool| tool.name == "read"));
        let actual = (
            request.effective_system_prompt.clone(),
            request.tools.clone(),
        );
        assert_eq!(&actual, prefix.get_or_insert_with(|| actual.clone()));
        let visible = serde_json::to_string(&request.messages).unwrap();
        assert_eq!(
            visible.matches("Direct tool read is unavailable").count(),
            usize::from(step > 0)
        );
        assert_eq!(
            visible
                .matches("Direct tool read is available again")
                .count(),
            usize::from(step == 3)
        );
        if step == 1 {
            assert_eq!(requests.len(), 2);
            assert!(visible.contains("was not executed"), "{visible}");
        }
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skill_changes_are_append_only_until_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("workspace/.agents/skills");
    let path = skills.join("sample/SKILL.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut requests = Vec::new();
    for (step, description) in [
        Some("Initial"),
        None,
        Some("Reenabled"),
        Some("Updated"),
        Some("Updated"),
        Some("Updated"),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(text) = description {
            std::fs::write(
                &path,
                format!("---\nname: sample\ndescription: {text}\n---\nPRIVATE_BODY"),
            )
            .unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        let mut scripts = vec![one_turn_script()];
        if step == 4 {
            scripts.push(summary_turn_script("current skills"));
        }
        let (runtime, model) = headless_runtime_with_options(
            &dir,
            scripts,
            Some(with_native_read(ToolRegistry::new())),
            None,
            HeadlessRuntimeOptions {
                skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
                    skills.clone(),
                ),
                ..Default::default()
            },
        )
        .await;
        runtime.activate();
        runtime
            .submit_inbound(text_content(&"inspect skills ".repeat(100)))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let request = model.requests().remove(0);
        let visible = serde_json::to_string(&request.messages).unwrap();
        assert!(!visible.contains("PRIVATE_BODY"));
        assert!(!request.effective_system_prompt.contains("PRIVATE_BODY"));
        if step < 5 {
            assert!(
                request
                    .effective_system_prompt
                    .contains("<description>Initial</description>")
            );
            assert_eq!(
                visible.matches("Skill sample is unavailable").count(),
                usize::from(step > 0)
            );
            assert_eq!(visible.matches("Reenabled").count(), usize::from(step >= 2));
            assert_eq!(visible.matches("Updated").count(), usize::from(step >= 3));
            requests.push(request);
        } else {
            assert!(
                request
                    .effective_system_prompt
                    .contains("<description>Updated</description>")
            );
            assert!(!visible.contains("Available skill (metadata"));
        }
        if step == 4 {
            runtime.compact_context(None, None).await.unwrap();
        }
        runtime.shutdown().await.unwrap();
    }
    assert_wire_prefix(&requests).await;
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_add_remove_preserves_the_provider_prefix() {
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    use rustx_declarations::capabilities::selection::SourceExposure;
    let directory = tempfile::tempdir().unwrap();
    let peer = HttpFixture::start(HttpFixtureControl::new()).await;
    let mut requests = Vec::new();
    for step in 0..4 {
        let mut options = HeadlessRuntimeOptions::default();
        options.source_policy.exposure = SourceExposure::CodeMode;
        if step == 1 || step == 2 {
            options.mcp_servers.insert(
                crate::runtime::identity::McpServerId::new("fixture"),
                peer.binding(),
            );
        }
        let (runtime, model) =
            headless_runtime_with_options(&directory, vec![one_turn_script()], None, None, options)
                .await;
        runtime.activate();
        runtime
            .submit_inbound(text_content("inspect MCP"))
            .await
            .unwrap();
        await_settled_ledger(&runtime, 0).await;
        let request = model.requests().remove(0);
        let visible = serde_json::to_string(&request.messages).unwrap();
        assert_eq!(
            visible.matches("Added namespace mcp__fixture").count(),
            usize::from(step > 0)
        );
        assert_eq!(
            visible.matches("Removed namespace mcp__fixture").count(),
            usize::from(step == 3)
        );
        requests.push(request);
        runtime.shutdown().await.unwrap();
    }
    assert_wire_prefix(&requests).await;
    peer.shutdown().await;
}
