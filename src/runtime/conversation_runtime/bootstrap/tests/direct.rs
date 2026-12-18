use super::*;
use crate::capabilities::selection::CodeMode;
use crate::model::{ModelProtocol, ModelRequest, event::ModelEvent, finish::ModelFinishReason};
use crate::scripted_suites::support::fake::{ScriptedCall, tool_call_events};
use serde_json::{Value, json};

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
    use crate::model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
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
    use crate::model::adapter::gateway_headers::tests::capture_bodies;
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
        assert_eq!(
            current
                .effective_system_prompt
                .contains("api() in codemode to find an available file reader"),
            step != 3
        );
        if step == 1 {
            assert_eq!(turns[0].messages, turns[1].messages);
            let visible = serde_json::to_string(&turns[2].messages).unwrap();
            assert!(visible.contains("not declared"));
            assert!(visible.contains("Added script tool read"));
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
async fn direct_withdrawal_and_mode_change_only_rebuild_authorized_slots() {
    let directory = tempfile::tempdir().unwrap();
    for (mode, read, expected) in [
        (CodeMode::Direct, false, false),
        (CodeMode::Direct, true, false),
        (CodeMode::Direct, false, false),
        (CodeMode::Hybrid, true, true),
        (CodeMode::Hybrid, false, false),
        (CodeMode::Hybrid, true, false),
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
async fn code_mode_background_discovery_preserves_adapter_prefix_and_global_search() {
    use crate::capabilities::selection::{
        SourceExposure, SourcePolicyDocument, SourceToolSelection,
    };
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    let directory = tempfile::tempdir().unwrap();
    let peer = HttpFixture::start(HttpFixtureControl::new()).await;
    let script = |id, code: &str| {
        call(
            id,
            "codemode",
            crate::tools::code_mode::TOOL_ID,
            json!({"code":code}),
        )
    };
    let mut requests = Vec::new();
    for (task, code) in [
        (
            "global",
            "return 'global-' + JSON.stringify(await searchTools('echo'))",
        ),
        (
            "named",
            "const hits = await searchTools('echo', {namespace:'mcp__fixture'}); text(hits); return await tools.read({})",
        ),
    ] {
        let named = task == "named";
        let (runtime, model) = headless_runtime_with_options(
            &directory,
            vec![script(task, code), one_turn_script()],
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
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !runtime
                .capability()
                .current_snapshot()
                .code_mode_directory()
                .unwrap()
                .render()
                .contains("fixture vocabulary")
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        runtime.submit_inbound(text_content(task)).await.unwrap();
        await_settled_ledger(&runtime, 0).await;
        assert_eq!(peer.control.catalog_reads(), 1);
        let turns = model.requests();
        assert_eq!(turns.len(), 2);
        assert!(!turns[0].tools.iter().any(|tool| tool.name == "read"));
        requests.extend(turns);
        runtime.shutdown().await.unwrap();
    }
    let result = serde_json::to_string(&requests[3].messages).unwrap();
    assert!(result.contains("script-only-receipt"), "{result}");
    let echo = peer.control.echo().replace('-', "_");
    assert!(
        serde_json::to_string(&requests[1].messages)
            .unwrap()
            .contains(&echo)
    );
    assert!(result.contains(&echo), "{result}");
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
            crate::tools::code_mode::TOOL_ID,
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
                crate::message::types::MessageBlock::Tool(tool) => Some(&tool.result),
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
