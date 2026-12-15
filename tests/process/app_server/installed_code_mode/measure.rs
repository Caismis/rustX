//! Opt-in #659 measurements. Feed the JSON capture to test-support/measure_tool_contracts.py.
//! Each catalog gets a fresh Session. The timed cases share a no-MCP Session.
use std::{
    fmt::Write as _,
    fs,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

use axum::serve::ListenerExt as _;
use serde_json::Value;

use super::super::{
    app_server_conformance::AppServerConformanceDriver as _, installed_products,
    isolated_server_pair, local_exec_command, stage_binary,
};
use super::{
    AbortOnDropHandle, Arc, CODE_MODE_WORKER, Fixture, FixtureReply, FixtureServer,
    LocalSessionManager, McpFixture, Method, Mutex, StreamableHttpServerConfig,
    StreamableHttpService, attach, bounded, code_mode_reply, driver, grant_environment_roots,
    initialize_client, json, result, settled, sse_fixture, start_turn, terminate,
};

const DIRECT: &str = "read";
const CHILD: &str = "return (await tools.read({path:'marker'})).trim();";
const CHILDREN: &str = "const values = []; for (let i=0; i<4; i++) values.push((await tools.read({path:'marker'})).trim()); return values.join('/');";
const GLOBAL: &str = r"
    const matches = await api({query:'echo'});
    if (!matches.includes('mcp__target') || !matches.includes('mcp__idle')) throw Error(matches);
    return ALL_TOOLS.map(t => t.name).sort().join(',');
";
const TARGET: &str = r"
    await api('mcp__target');
    return ALL_TOOLS.map(t => t.name).sort().join(',');
";

fn direct_read(id: &str) -> FixtureReply {
    let response = json!({
        "id":"direct-read", "object":"chat.completion.chunk", "created":1, "model":"test",
        "choices":[{"index":0, "finish_reason":"tool_calls", "delta":{
            "role":"assistant", "tool_calls":[{"index":0, "id":id, "type":"function",
                "function":{"name":"read", "arguments":json!({"path":"marker"}).to_string()}}]
        }}]
    });
    FixtureReply::body(
        200,
        "OK",
        "text/event-stream",
        format!("data: {response}\n\ndata: [DONE]\n\n"),
    )
}

async fn serve(mcp: McpFixture, connections: Arc<AtomicUsize>) -> (String, AbortOnDropHandle<()>) {
    let service = StreamableHttpService::<McpFixture, LocalSessionManager>::new(
        move || Ok(mcp.clone()),
        Arc::default(),
        StreamableHttpServerConfig::default().with_json_response(true),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let listener = listener.tap_io(move |_| {
        connections.fetch_add(1, Ordering::Release);
    });
    let task = tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
            .await
            .unwrap();
    });
    (url, AbortOnDropHandle::new(task))
}

async fn measure(case: &str) -> Value {
    let fixture = Fixture::new().await;
    let workspace = fixture.root.path().join("a");
    fs::write(workspace.join("marker"), "sample-data").unwrap();
    grant_environment_roots(&fixture, std::slice::from_ref(&workspace));
    let home = fixture.root.path().join("home/rustx");
    let group = if case == "direct" {
        "direct"
    } else {
        "code_mode"
    };
    let mut tools = json!({
        "mode": if case == "only" { "code_only" } else { "hybrid" },
        "native": {"read":"direct", "write":"direct", "edit":"direct", "grep":"direct",
            "find":"direct", "ls":"direct", "bash":"direct", "ask_user_question":"direct", "present":"direct"},
    });
    let mut servers = Vec::new();
    let mut peers = Vec::new();
    let full = case != "no_mcp";
    if full {
        let profiles = home.join(".agents/agents");
        fs::create_dir_all(&profiles).unwrap();
        fs::write(
            profiles.join("reader.toml"),
            r#"description = "Workspace reader"
instructions = "Read the requested file."
[tools.native]
read = "direct"
"#,
        )
        .unwrap();
        // The resource-only All grant admits all three helpers without adding
        // external declarations. Only targeted demand may wake the other peers.
        let mut mcp = String::new();
        for name in ["resources", "target", "idle"] {
            let resource = name == "resources";
            let peer = McpFixture {
                resources_supported: resource,
                tools_disabled: resource,
                ..McpFixture::default()
            };
            let connections = Arc::new(AtomicUsize::new(0));
            let (url, task) = serve(peer.clone(), connections.clone()).await;
            servers.push(task);
            peers.push((name, peer, connections));
            writeln!(mcp, "[mcp_servers.{name}]\nurl = \"{url}\"").unwrap();
            tools["sources"][name] = if resource {
                json!({"exposure":"direct", "selection":"all"})
            } else {
                json!({"exposure":"code_mode", "selection":["echo"]})
            };
        }
        fs::write(home.join(".agents/mcp.toml"), mcp).unwrap();
    }
    let next = Arc::new(Mutex::new(None));
    let reply = next.clone();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let observed = arrivals.clone();
    let provider = FixtureServer::start(move |_, _| {
        let now = Instant::now();
        let mut counts = json!({});
        for (name, peer, connections) in &peers {
            counts[*name] = json!({
                "tcp_connections":connections.load(Ordering::Acquire),
                "discover":peer.discover_calls.load(Ordering::Acquire),
                "tools_list":peer.list_tools_calls.load(Ordering::Acquire)
            });
        }
        observed.lock().unwrap().push((now, counts));
        reply
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| sse_fixture("openai_chat", "plain_text.sse"))
    })
    .await;
    let path = home.join("rustx.toml");
    let source = fs::read_to_string(&path)
        .unwrap()
        .replace("http://127.0.0.1:9/v1", &provider.url("/v1"));
    let mut config: toml::Value = toml::from_str(&source).unwrap();
    config
        .as_table_mut()
        .unwrap()
        .insert("approval_mode".into(), "full_access".into());
    tools["native"]["todo"] = json!("direct");
    if full {
        tools["native"]["goal"] = json!(group);
        tools["native"]["scheduler"] = json!(group);
    }
    config["agent"]["tools"] = toml::Value::try_from(tools).unwrap();
    if full {
        config["agent"]
            .as_table_mut()
            .unwrap()
            .insert("agents".into(), vec![toml::Value::from("reader")].into());
    }
    fs::write(path, toml::to_string_pretty(&config).unwrap()).unwrap();

    let (bin, program) = isolated_server_pair();
    if !bin.path().join(CODE_MODE_WORKER).exists() {
        stage_binary(
            bin.path(),
            CODE_MODE_WORKER,
            &std::env::current_exe()
                .unwrap()
                .with_file_name(CODE_MODE_WORKER),
        );
    }
    let session = &fixture.sessions[0];
    let startup = Instant::now();
    let mut server = local_exec_command(&program, &fixture, session.as_str(), &workspace)
        .env("TEST_KEY", "fixture")
        .spawn()
        .unwrap();
    let client = driver::jsonl(server.stdout.take().unwrap(), server.stdin.take().unwrap());
    initialize_client(&client).await;
    let target = attach(&client, session.clone(), 2).await;
    let mut cases = vec![
        ("global", GLOBAL, ""),
        ("target", TARGET, "mcp__target__echo"),
    ];
    if !full {
        cases.clear();
        let mut paths = [
            (DIRECT, "", "sample-data"),
            ("compute", "return 'answer=' + (6 * 7);", "answer=42"),
            ("one_read", CHILD, "sample-data"),
            (
                "four_reads",
                CHILDREN,
                "sample-data/sample-data/sample-data/sample-data",
            ),
        ];
        // Rotate the order as canonical history grows.
        for _ in 0..paths.len() {
            cases.extend(paths);
            paths.rotate_left(1);
        }
    }
    let mut samples = Vec::new();
    let mut initial = Value::Null;
    for (index, (name, code, expected)) in cases.into_iter().enumerate() {
        let id = format!("{name}-{index}");
        *next.lock().unwrap() = Some(if name == DIRECT {
            direct_read(&id)
        } else {
            code_mode_reply(&id, code)
        });
        let start = Instant::now();
        let turn = start_turn(&client, &target, &id).await;
        let settlement = settled(&client, &target);
        tokio::pin!(settlement);
        let state = loop {
            tokio::select! {
                state = &mut settlement => break state,
                _ = client.next_notification() => {}
            }
        };
        let turn_us = start.elapsed().as_micros();
        assert_eq!(state["attempt"]["attempt_id"], turn.as_str(), "{state}");
        assert_eq!(
            state["attempt"]["phase"]["outcome"]["type"], "completed",
            "{state}"
        );
        assert_eq!(
            provider.attempt_count(),
            u64::try_from(2 * index + 2).unwrap()
        );
        if index == 0 {
            initial = serde_json::from_str(&provider.request_body(0)).unwrap();
        }
        let response: Value = serde_json::from_str(&provider.request_body(2 * index + 1)).unwrap();
        let result = response["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
            .unwrap();
        let content = result["content"].as_str().unwrap();
        assert!(content.contains(expected), "{content}");
        if name != DIRECT {
            assert!(content.contains("Script completed"), "{content}");
        }
        let times = arrivals.lock().unwrap();
        let (first, before) = &times[2 * index];
        let (second, after) = &times[2 * index + 1];
        samples.push(json!({"case":name, "turn_us":turn_us,
            "provider_gap_us":second.duration_since(*first).as_micros(),
            "before":before, "after":after}));
        if full {
            let asleep = json!({"tcp_connections":0,"discover":0,"tools_list":0});
            assert_eq!(after["idle"], asleep);
            assert_eq!(before["target"], asleep);
            assert_eq!(after["target"]["tools_list"], usize::from(name == "target"));
            assert_eq!(response["tools"], initial["tools"], "{case} after {name}");
            samples[index]["script_directory"] = json!(content);
            if name == "global" {
                assert!(before["resources"]["discover"].as_u64().unwrap() > 0);
                assert_eq!(before, after);
            } else {
                assert!(after["target"]["discover"].as_u64().unwrap() > 0);
            }
        }
    }
    let first_us = arrivals.lock().unwrap()[0]
        .0
        .duration_since(startup)
        .as_micros();
    result(&client, Method::SessionDetach { target }).await;
    client.close().await;
    terminate(&server);
    let output = server.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    json!({"spawn_to_first_request_us":first_us, "samples":samples,
        "workspace":workspace, "tools":initial["tools"], "messages":initial["messages"]})
}

#[tokio::test]
#[ignore = "offline tool measurements, requires prepared companions, no timing gate"]
async fn measure_tool_contracts() {
    let output = std::env::var_os("RUSTX_BENCH_OUTPUT").expect("capture path");
    let mut capture = json!({"environment":{
        "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
        "available_parallelism":std::thread::available_parallelism().unwrap().get(),
        "debug_assertions":cfg!(debug_assertions), "installed_products":installed_products(),
        "provider":"loopback OpenAI Chat Completions fixture", "approval_mode":"full_access",
        "execution":"local Execution Client over Unix socket"
    }});
    let mut directory = Vec::new();
    for (case, count) in [
        ("direct", 18),
        ("deferred", 11),
        ("only", 1),
        ("no_mcp", 11),
    ] {
        let run = bounded(Box::pin(measure(case))).await;
        let names: Vec<_> = run["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), count, "{case}: {names:?}");
        assert!(names.contains(&"codemode"));
        if case == "direct" {
            directory.extend(
                names
                    .into_iter()
                    .filter(|name| *name != "codemode")
                    .map(str::to_owned),
            );
            directory.extend(
                [
                    "job_list",
                    "job_output",
                    "job_kill",
                    "subagent",
                    "list_agents",
                    "send_message",
                    "wait_agent",
                    "interrupt_agent",
                    "list_mcp_resources",
                    "list_mcp_resource_templates",
                    "read_mcp_resource",
                ]
                .map(str::to_owned),
            );
            directory.sort();
        }
        if case != "no_mcp" {
            let mut expected = directory.clone();
            for (index, sample) in run["samples"].as_array().unwrap().iter().enumerate() {
                if index == 1 {
                    expected.push("mcp__target__echo".to_owned());
                    expected.sort();
                }
                let actual = sample["script_directory"].as_str().unwrap();
                assert!(actual.contains(&expected.join(",")), "{case}: {actual}");
            }
        }
        capture[case] = run;
    }
    fs::write(output, serde_json::to_vec_pretty(&capture).unwrap()).unwrap();
}
