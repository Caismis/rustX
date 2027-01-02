use std::{
    collections::VecDeque,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use base64::Engine as _;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt as _;
use tokio_util::task::AbortOnDropHandle;
use {
    rustx::app_server::protocol::{
        AttachmentTarget, Method, MethodResult, RequestId, ServerMessage, ServerOutput,
        ServerRequestMethod, TurnInputDisposition, UserInputBlock,
    },
    rustx::runtime::identity::AttemptId,
    rustx::session_view::checkpoint::ViewCheckpoint,
    rustx::session_view::{ViewAttemptPhase, ViewOutcome},
    rustx::tools::mcp::fixture::FixtureServer as McpFixture,
    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
    rustx_transcript::message::content::TextBlock,
};

use super::{
    Child, Fixture, bounded, installed_products, isolated_server_pair, terminate, websocket_startup,
};
use crate::{
    app_server_host::peer::Peer,
    common::{FixtureReply, FixtureServer, HeaderGate, sse_fixture},
};

fn completion(delta: &Value, finish: &str) -> FixtureReply {
    let chunk = json!({
        "id":"permission-test", "object":"chat.completion.chunk", "created":1, "model":"test",
        "choices":[{"index":0, "finish_reason":finish, "delta":delta}]
    });
    FixtureReply::body(
        200,
        "OK",
        "text/event-stream",
        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
    )
}

fn script(id: &str, code: &str) -> FixtureReply {
    let arguments = json!({"code":code});
    completion(
        &json!({"role":"assistant", "tool_calls":[{
            "index":0, "id":id, "type":"function",
            "function":{"name":"codemode", "arguments":arguments.to_string()}
        }]}),
        "tool_calls",
    )
}

fn review(answer: &str) -> FixtureReply {
    completion(&json!({"role":"assistant", "content":answer}), "stop")
}

const ALLOW: &str = r#"{"decision":"allow","explanation":"requested operation"}"#;
const DENY: &str = r#"{"decision":"deny","explanation":"outside the requested task"}"#;

fn review_facts(request: &Value) -> Value {
    assert_eq!(
        request["response_format"]["json_schema"]["name"], "permission_review",
        "{request}"
    );
    assert!(request.get("tools").is_none_or(|tools| tools == &json!([])));
    let prompt = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    let (_, facts) = prompt.split_once("native_facts_json: ").unwrap();
    serde_json::from_str(facts).unwrap()
}

fn tool_result(request: &Value, id: &str) -> String {
    let results: Vec<_> = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .collect();
    assert_eq!(results.len(), 1, "expected one result for {id}: {request}");
    results[0]["content"].as_str().unwrap().to_owned()
}

mod contracts;
mod release;

enum Scenario {
    Hosted,
    Files,
    Resource,
    Batch,
    WorkflowAsk,
    AgentResource { exact: bool },
    Goal,
    Agent,
    Workflow,
    Release(release::Git),
    Background,
    ReviewTimeout,
}

struct Run {
    endpoint: String,
    peer: Peer,
    target: AttachmentTarget,
    server: Child,
    provider: FixtureServer,
    replies: Arc<Mutex<VecDeque<FixtureReply>>>,
    workspace: PathBuf,
    mode: ApprovalMode,
    diagnostics: AbortOnDropHandle<()>,
    _resource: Option<AbortOnDropHandle<()>>,
    bin: tempfile::TempDir,
    fixture: Fixture,
}

struct Turn {
    id: AttemptId,
    before: usize,
}

impl Run {
    async fn start(mode: ApprovalMode, scenario: Scenario) -> Self {
        installed_products().expect("extracted release archives");
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let queue = replies.clone();
        let timeout = matches!(scenario, Scenario::ReviewTimeout);
        let provider = FixtureServer::start_with_body(move |_, _, body| {
            if timeout && body.contains("native_facts_json: ") {
                return review(ALLOW).with_header_delay(5_000);
            }
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| sse_fixture("openai_chat", "plain_text.sse"))
        })
        .await;
        let fixture = Fixture::new().await;
        let workspace = fixture.root.path().join("a");
        fs::write(workspace.join("marker"), "installed workspace").unwrap();
        let home = fixture.root.path().join("home/rustx");
        let catalog = home.join("rustx.toml");
        let defaults = fs::read_to_string(&catalog)
            .unwrap()
            .replace("http://127.0.0.1:9/v1", &provider.url("/v1"));
        let mut config: toml::Value = toml::from_str(&defaults).unwrap();
        config
            .as_table_mut()
            .unwrap()
            .insert("approval_mode".into(), mode.as_str().into());
        for (_, model) in config["models"].as_table_mut().unwrap() {
            model["capabilities"]
                .as_table_mut()
                .unwrap()
                .insert("json_schema_output".into(), true.into());
        }
        let mut resource = None;
        if matches!(scenario, Scenario::Agent | Scenario::AgentResource { .. }) {
            let profiles = home.join(".agents/agents");
            fs::create_dir_all(&profiles).unwrap();
            fs::write(
                profiles.join("writer.md"),
                "---\ndescription: Workspace writer\n---\n\nCarry out the delegated task.\n",
            )
            .unwrap();
        }
        match scenario {
            Scenario::Files
            | Scenario::Agent
            | Scenario::Hosted
            | Scenario::Background
            | Scenario::Goal => {}
            Scenario::ReviewTimeout => {
                config.as_table_mut().unwrap().insert(
                    "model_timeout_policy".into(),
                    toml::Value::try_from(json!({"response_start_timeout_seconds":0.5})).unwrap(),
                );
            }
            Scenario::Release(ref git) => {
                resource = Some(git.clone().install(&home, &workspace).await);
            }
            Scenario::Workflow => {
                let workflows = home.join(".agents/workflows");
                fs::create_dir_all(&workflows).unwrap();
                fs::write(
                    workflows.join("write_once.yaml"),
                    r"description: Write a workspace file.
timeout_seconds: 20
block:
  input: {type: object, properties: {}, additionalProperties: false}
  nodes:
    start_run: {type: start}
    persist:
      type: tool
      selector: {origin: builtin, name: write}
      arguments:
        type: literal
        value: {path: .env.workflow, content: written}
      result: {type: text}
    done: {type: return, outputs: []}
  edges: [{from: start_run, to: persist}, {from: persist, to: done}]
",
                )
                .unwrap();
                fs::write(
                    workflows.join("inspect_code.yaml"),
                    r"description: Inspect the interpreter payload.
timeout_seconds: 20
block:
  input:
    type: object
    properties: {message: {type: string}}
    required: [message]
    additionalProperties: false
  nodes:
    start_run: {type: start}
    check:
      type: code
      code_language: javascript
      variables:
        message: {type: reference, path: [args, message]}
      code: |
        function main({message}) { return {result: message}; }
      outputs: {result: string}
    done: {type: return, outputs: [{variable: result, value_selector: [check, result]}]}
  edges: [{from: start_run, to: check}, {from: check, to: done}]
",
                )
                .unwrap();
            }
            Scenario::Resource
            | Scenario::AgentResource { .. }
            | Scenario::Batch
            | Scenario::WorkflowAsk => {
                if matches!(scenario, Scenario::Batch | Scenario::WorkflowAsk) {
                    let workflows = home.join(".agents/workflows");
                    fs::create_dir_all(&workflows).unwrap();
                    let entry = if matches!(scenario, Scenario::WorkflowAsk) {
                        "permissions: {plan: deny, automatic: ask, full_access: ask}"
                    } else {
                        ""
                    };
                    let graph = r"description: Echo once per item.
timeout_seconds: 40
block:
  input:
    type: object
    properties:
      items: {type: array, items: {type: string}}
    required: [items]
    additionalProperties: false
  nodes:
    start_run: {type: start}
    each:
      type: iteration
      iterator: {type: reference, path: [args, items]}
      output: {type: reference, path: [echo, text]}
      error_handle_mode: continue_on_error
      body:
        nodes:
          begin: {type: start}
          echo:
            type: tool
            selector: {origin: source, source_id: fixture, name: echo}
            arguments: {type: literal, value: {}}
            result: {type: text}
            retry: {max_retries: 2, interval_seconds: 0.1}
            on_error: {type: default_value, value: {text: substituted}}
        edges: [{from: begin, to: echo}]
    done:
      type: return
      outputs: [{variable: rows, value_selector: [each, output]}]
  edges: [{from: start_run, to: each}, {from: each, to: done}]
";
                    fs::write(workflows.join("batch.yaml"), format!("{entry}\n{graph}")).unwrap();
                }

                let mcp = McpFixture {
                    echo_call_count_file: Some(workspace.join("echo-calls")),
                    ..McpFixture::default()
                };
                let service = StreamableHttpService::<McpFixture, LocalSessionManager>::new(
                    move || Ok(mcp.clone()),
                    Arc::default(),
                    StreamableHttpServerConfig::default().with_json_response(true),
                );
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                resource = Some(AbortOnDropHandle::new(tokio::spawn(async move {
                    axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
                        .await
                        .unwrap();
                })));
                let policy = match scenario {
                    Scenario::Batch => "",
                    Scenario::AgentResource { exact: false } => {
                        "[mcp_servers.fixture.permissions]\nplan='deny'\nautomatic='deny'\nfull_access='deny'"
                    }
                    Scenario::AgentResource { exact: true } => {
                        "[mcp_servers.fixture.permissions]\nplan='allow'\nautomatic='allow'\nfull_access='allow'\n[mcp_servers.fixture.tools.echo.permissions]\nplan='deny'\nautomatic='deny'\nfull_access='deny'"
                    }
                    _ => {
                        "[mcp_servers.fixture.tools.echo.permissions]\nplan='deny'\nautomatic='ask'\nfull_access='ask'"
                    }
                };
                fs::create_dir_all(home.join(".agents")).unwrap();
                fs::write(
                    home.join(".agents/mcp.toml"),
                    format!(
                        r#"[mcp_servers.fixture]
url = "http://{address}/mcp"
{policy}
"#
                    ),
                )
                .unwrap();
            }
        }
        fs::write(catalog, toml::to_string_pretty(&config).unwrap()).unwrap();

        let (bin, program) = isolated_server_pair();
        let token = fixture.root.path().join("token");
        fs::write(&token, "trusted-host-test").unwrap();
        let mut server = fixture
            .command_with_program(program, "ws://127.0.0.1:0")
            .arg("--token-file")
            .arg(token)
            .arg("--local-session-root")
            .arg(&workspace)
            .spawn()
            .unwrap();
        let (endpoint, stderr) = websocket_startup(&mut server).await;
        let diagnostics = AbortOnDropHandle::new(tokio::spawn(async move {
            let mut lines = stderr.lines();
            while let Some(line) = lines.next_line().await.unwrap() {
                eprintln!("{line}");
            }
        }));
        let mut peer = Peer::connect(&endpoint).await;
        let thread = if matches!(scenario, Scenario::Hosted) {
            contracts::host_session(&mut peer, workspace.clone()).await
        } else {
            let MethodResult::Session { session, .. } = peer
                .rpc(Method::SessionRead {
                    session_id: fixture.sessions[0].clone(),
                    browse: false,
                })
                .await
            else {
                panic!("session")
            };
            session.active_conversation_id
        };
        let target = peer.follow(thread).await;
        Self {
            endpoint,
            peer,
            target,
            server,
            provider,
            replies,
            workspace,
            mode,
            diagnostics,
            _resource: resource,
            bin,
            fixture,
        }
    }

    async fn begin(&mut self, task: &str, replies: impl IntoIterator<Item = FixtureReply>) -> Turn {
        let before = self.provider.request_bodies().len();
        {
            let mut queue = self.replies.lock().unwrap();
            assert!(queue.is_empty());
            queue.extend(replies);
        }
        let MethodResult::TurnInputAccepted {
            turn_id,
            disposition: TurnInputDisposition::Started,
            ..
        } = self
            .peer
            .rpc(Method::TurnStart {
                target: self.target.input_target(),
                input_id: uuid::Uuid::new_v4().to_string(),
                content: vec![UserInputBlock::Text(TextBlock {
                    text: task.to_owned(),
                })],
            })
            .await
        else {
            panic!("turn admission")
        };
        Turn {
            id: turn_id,
            before,
        }
    }

    async fn checkpoint(&mut self) -> Box<ViewCheckpoint> {
        let MethodResult::Checkpoint { checkpoint } = self
            .peer
            .rpc(Method::SessionCheckpoint {
                target: self.target.clone(),
                trace_records: vec![],
            })
            .await
        else {
            panic!("checkpoint")
        };
        assert_eq!(checkpoint.snapshot.effective_approval_mode, self.mode);
        checkpoint
    }

    async fn settle(&mut self, turn: Turn, cancelled: bool) -> Vec<Value> {
        self.peer.settled(&turn.id).await;
        let checkpoint = self.checkpoint().await;
        assert!(
            checkpoint.snapshot.pending_interactions.is_empty(),
            "unresolved interactions after settlement: {:?}",
            checkpoint.snapshot.pending_interactions
        );
        let attempt = checkpoint.snapshot.attempt.as_ref().unwrap();
        assert_eq!(attempt.attempt_id.as_ref(), Some(&turn.id));
        let ViewAttemptPhase::Settled { outcome } = &attempt.phase else {
            panic!("{attempt:?}")
        };
        assert!(
            matches!(
                (cancelled, outcome),
                (true, ViewOutcome::Cancelled { .. }) | (false, ViewOutcome::Completed { .. })
            ),
            "{outcome:?}"
        );
        let requests: Vec<Value> = self
            .provider
            .request_bodies()
            .into_iter()
            .skip(turn.before)
            .map(|body| serde_json::from_str(&body).unwrap())
            .collect();
        let tools = requests[0]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 8, "{tools:?}");
        for name in [
            "read",
            "write",
            "edit",
            "bash",
            "present",
            "ask_user_question",
            "codemode",
            "tool_search",
        ] {
            assert!(
                tools.iter().any(|tool| tool["function"]["name"] == name),
                "{tools:?}"
            );
        }
        assert!(
            self.replies.lock().unwrap().is_empty(),
            "missing provider request: {requests:?}"
        );
        requests
    }

    async fn finish(&mut self, turn: Turn, id: &str, count: usize) -> String {
        let requests = self.settle(turn, false).await;
        assert_eq!(requests.len(), count, "{requests:?}");
        tool_result(requests.last().unwrap(), id)
    }

    async fn plain(&mut self, id: &str, code: &str) -> String {
        let turn = self.begin(id, [script(id, code)]).await;
        self.finish(turn, id, 2).await
    }

    async fn approval(&mut self) -> (RequestId, Value) {
        let request = loop {
            if let ServerMessage::Request(request) = self.peer.callback().await {
                break request;
            }
        };
        let ServerRequestMethod::Interaction {
            thread_id,
            interaction,
        } = request.call
        else {
            panic!("approval")
        };
        assert_eq!(thread_id, self.target.conversation_id);
        let MethodResult::InteractionValueChunk {
            interaction: actual,
            path,
            next_offset,
            bytes_base64,
            offset,
            readable_end,
        } = self
            .peer
            .rpc(Method::InteractionValueRead {
                target: self.target.clone(),
                interaction: interaction.interaction.clone(),
                path: vec![],
                offset: 0,
                max_bytes: 65_536,
            })
            .await
        else {
            panic!("approval body")
        };
        assert_eq!(actual, interaction.interaction);
        assert_eq!(offset, 0);
        assert_eq!(path, [] as [String; 0]);
        assert!(next_offset.is_none(), "small test input must fit one chunk");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(bytes_base64)
            .unwrap();
        assert_eq!(bytes.len() as u64, readable_end);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["id"], json!(actual.interaction_id));
        let kind = &body["kind"];
        assert_eq!(kind["type"], "approval");
        assert!(kind["invocation_id"].is_object());
        assert_eq!(kind["approval_mode"], self.mode.as_str());
        assert_eq!(kind["cwd"], json!(self.workspace));
        (request.id, kind.clone())
    }

    async fn answer(&mut self, request: &RequestId, decision: Value) {
        self.peer.reply(json!({"jsonrpc":"2.0", "id":request, "result":{"type":"approval", "decision":decision}})).await;
    }

    async fn shutdown(mut self) -> Fixture {
        self.peer
            .rpc(Method::SessionDetach {
                target: self.target,
            })
            .await;
        drop(self.peer);
        terminate(&self.server);
        assert!(self.server.wait().await.unwrap().success());
        self.fixture
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn plan_checks_only_called_tools_after_resolving_arguments() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Plan, Scenario::Files).await;
        let output = run
            .plain(
                "literal",
                r"
            if (false) await tools.write({path:'forbidden', content:'not reached'});
            const path = 'PLAN.md';
            await tools.write({path, content:'original'});
            return await tools.read({path:'marker'});
        ",
            )
            .await;
        assert!(output.contains("installed workspace"), "{output}");
        for (id, target) in [
            ("dot", "tools.write"),
            ("dynamic", "tools[['wr','ite'].join('')]"),
        ] {
            let code = format!("return await {target}({{path:'forbidden',content:'no'}});");
            let output = run.plain(id, &code).await;
            assert!(output.contains("authority_denied"), "{output}");
            assert!(!run.workspace.join("forbidden").exists());
        }
        assert_eq!(
            fs::read_to_string(run.workspace.join("PLAN.md")).unwrap(),
            "original"
        );
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn automatic_skips_program_review_and_runs_one_hundred_writes_and_commands() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        assert!(run.plain("pure", "return 21 * 2;").await.contains("42"));
        let code = r"
            for (let i = 0; i < 100; ++i) {
                await tools.write({path:'report-' + i, content:String(i)});
                const result = await tools.bash({command:'mkdir folder-' + i});
                if (result.exit_code !== 0) throw Error('directory ' + i);
            }
            return 'all done';
        ";
        let output = run.plain("many", code).await;
        assert!(output.contains("all done"), "{output}");
        for i in 0..100 {
            assert_eq!(
                fs::read_to_string(run.workspace.join(format!("report-{i}"))).unwrap(),
                i.to_string()
            );
            assert!(run.workspace.join(format!("folder-{i}")).is_dir());
        }
        run.shutdown().await;
    })
    .await;
}

const WRITE: &str = r"
    const name = ['wr','ite'].join('');
    await tools[name]({path:'.env.test', content:'original'});
    return 'wrote original';
";
const ASK: &str = r#"{"decision":"ask","explanation":"Confirm this write"}"#;

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn automatic_reviews_the_resolved_child_once_and_cancels_before_dispatch() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let path = run.workspace.join(".env.test");
        let turn = run
            .begin("rejected", [script("rejected", WRITE), review(DENY)])
            .await;
        let output = run.finish(turn, "rejected", 3).await;
        assert!(
            output.contains("outside the requested task") && output.contains("authority_denied"),
            "{output}"
        );
        assert!(!path.exists());
        let gate = HeaderGate::new();
        let turn = run
            .begin(
                "cancel review",
                [
                    script("cancel-review", WRITE),
                    review(ALLOW).with_header_gate(gate.clone()),
                ],
            )
            .await;
        gate.wait_entered().await;
        run.peer
            .rpc(Method::TurnCancel {
                target: run.target.clone(),
                turn_id: turn.id.clone(),
            })
            .await;
        let requests = run.settle(turn, true).await;
        gate.release();
        assert_eq!(requests.len(), 2);
        let facts = review_facts(&requests[1]);
        let invocation = &facts["invocation"];
        assert_eq!(invocation["tool_name"], "write");
        assert_eq!(invocation["invocation_id"]["caller"], "programmatic");
        assert_eq!(
            invocation["business_arguments"],
            json!({"path":".env.test","content":"original"})
        );
        assert!(!path.exists());
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn reviewer_failure_requires_a_human_decision_on_the_prepared_child() {
    for scenario in [Scenario::Files, Scenario::ReviewTimeout] {
        bounded(async {
            let timeout = matches!(scenario, Scenario::ReviewTimeout);
            let mut run = Run::start(ApprovalMode::Automatic, scenario).await;
            let mut replies = vec![script("check", WRITE)];
            if !timeout {
                replies.push(review("not JSON"));
            }
            let turn = run.begin("check", replies).await;
            let (pending, shown) = run.approval().await;
            assert_eq!(shown["tool_name"], "write");
            assert_eq!(
                shown["arguments"],
                json!({"path":".env.test","content":"original"})
            );
            assert!(!run.workspace.join(".env.test").exists());
            run.answer(&pending, json!({"type":"deny","reason":"stop here"}))
                .await;
            let requests = run.settle(turn, false).await;
            assert!(requests.len() >= 3);
            let output = tool_result(requests.last().unwrap(), "check");
            assert!(output.contains("stop here"), "{output}");
            assert!(!run.workspace.join(".env.test").exists());
            run.shutdown().await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn child_approval_cannot_be_reused_or_change_the_prepared_arguments() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let path = run.workspace.join(".env.test");
        let turn = run
            .begin("authorize", [script("original", WRITE), review(ASK)])
            .await;
        let (original, shown) = run.approval().await;
        assert_eq!(
            shown["arguments"],
            json!({"path":".env.test","content":"original"})
        );
        assert!(!path.exists());
        run.answer(&original, json!({"type":"allow"})).await;
        let output = run.finish(turn, "original", 3).await;
        assert!(output.contains("wrote original"), "{output}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        let changed = WRITE.replace("original", "changed");
        let turn = run
            .begin("replace", [script("changed", &changed), review(ASK)])
            .await;
        let (replacement, shown) = run.approval().await;
        assert_ne!(original, replacement);
        assert_eq!(shown["arguments"]["content"], "changed");
        run.answer(
            &replacement,
            json!({"type":"deny","reason":"keep the original"}),
        )
        .await;
        let output = run.finish(turn, "changed", 3).await;
        assert!(output.contains("keep the original"), "{output}");
        let turn = run
            .begin("substitute", [script("substitute", &changed), review(ASK)])
            .await;
        let (pending, _) = run.approval().await;
        run.peer
            .reply(json!({"jsonrpc":"2.0", "id":pending, "result":{
                "type":"approval", "decision":{"type":"allow"},
                "arguments":{"path":"substitute","content":"unexpected"}
            }}))
            .await;
        let result = run.finish(turn, "substitute", 3).await;
        assert!(!result.contains("Script completed"), "{result}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert!(!run.workspace.join("substitute").exists());
        run.shutdown().await;
    })
    .await;
}

const ECHO: &str = r"
    const name = ['mcp', 'fixture', 'echo'].join('__');
    const result = await tools[name]({});
    return result.content[0].text;
";

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn child_ask_preserves_a_completed_write_and_never_replays_the_program() {
    for (case, mode) in [
        ("allow", ApprovalMode::Automatic),
        ("deny", ApprovalMode::FullAccess),
        ("cancel", ApprovalMode::Automatic),
    ] {
        bounded(async {
            let mut run = Run::start(mode, Scenario::Resource).await;
            let code = format!("await tools.write({{path:'first',content:'once'}}); {ECHO}");
            let turn = run.begin(case, [script(case, &code)]).await;
            let (request, shown) = run.approval().await;
            assert_eq!(shown["arguments"], json!({}));
            assert!(shown["tool_name"].as_str().unwrap().contains("echo"));
            assert_eq!(shown["invocation_id"]["caller"], "programmatic");
            assert!(shown["invocation_id"]["parent"]["assistant_message_id"].is_string());
            let first = run.workspace.join("first");
            let calls = run.workspace.join("echo-calls");
            assert!(!calls.exists());
            assert_eq!(fs::read_to_string(&first).unwrap(), "once");
            fs::rename(&first, run.workspace.join("saved")).unwrap();
            match case {
                "cancel" => {
                    run.peer
                        .rpc(Method::TurnCancel {
                            target: run.target.clone(),
                            turn_id: turn.id.clone(),
                        })
                        .await;
                    assert_eq!(run.settle(turn, true).await.len(), 1);
                    run.answer(&request, json!({"type":"allow"})).await;
                    assert!(!calls.exists());
                }
                "deny" => {
                    run.answer(&request, json!({"type":"deny","reason":"declined"}))
                        .await;
                    let output = run.finish(turn, case, 2).await;
                    assert!(
                        output.contains("authority_denied") && output.contains("declined"),
                        "{output}"
                    );
                    assert!(!calls.exists());
                }
                _ => {
                    run.answer(&request, json!({"type":"allow"})).await;
                    let result = run.finish(turn, case, 2).await;
                    assert!(result.contains("fixture echo"), "{result}");
                    assert_eq!(fs::read_to_string(calls).unwrap(), "echo\n");
                }
            }
            assert!(!first.exists());
            run.shutdown().await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn dispatch_cannot_override_deny_or_restore_absent_tools() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Plan, Scenario::Resource).await;
        for (id, code, diagnostic) in [
            ("denied", ECHO, "Unknown method"),
            (
                "interactive",
                "return await tools.ask_user_question({});",
                "Unknown method",
            ),
            (
                "absent",
                "return await tools.ls({path:'.'});",
                "Unknown method",
            ),
        ] {
            let output = run.plain(id, code).await;
            assert!(
                output.contains("Script failed") && output.contains(diagnostic),
                "{output}"
            );
            assert!(output.contains("tool_search"), "{output}");
        }
        assert!(!run.workspace.join("echo-calls").exists());
        assert_eq!(
            fs::read_to_string(run.workspace.join("marker")).unwrap(),
            "installed workspace"
        );
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn script_needs_a_current_goal_revision_and_unused_human_grant() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Goal).await;
        let code = r"
            const created = (await tools.create_goal({objective:'Maintain the index'})).goal;
            const first = {goal_id:created.id, revision:created.revision};
            const paused = (await tools.update_goal({...first, action:'pause'})).goal;
            try { await tools.update_goal({...first, action:'complete'}); }
            catch (error) { text(String(error)); }
            const current = (await tools.get_goal({})).goal;
            if (current.phase !== 'paused' || current.revision !== paused.revision) throw Error('stale update committed');
            await tools.update_goal({goal_id:current.id, revision:current.revision, action:'complete'});
            try { await tools.create_goal({objective:'Another objective'}); }
            catch (error) { text(String(error)); }
            const last = (await tools.get_goal({})).goal;
            if (last.phase !== 'complete' || last.id !== created.id) throw Error('grant reused');
            return 'one completed goal';
        ";
        let turn = run.begin("Create one persistent goal to maintain the index, pause it and mark it complete", [script("goal", code)]).await;
        let output = run.finish(turn, "goal", 2).await;
        assert!(output.contains("Stale GoalRef"), "{output}");
        assert!(output.contains("Human request authorization"), "{output}");
        assert!(output.contains("one completed goal"), "{output}");
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn a_delegated_activation_gets_its_own_review_and_cannot_inherit_the_parent_allow() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Agent).await;
        let parent = r"
            const done = await tools.agent__spawn({profile:'writer', task:'Write the delegated file', wait:true});
            if (done.status !== 'completed' || !done.agent_id || !done.activation_id) throw Error('wrong activation');
            return 'activation settled';
        ";
        let turn = run.begin("Delegate a write", [script("parent", parent), review(ALLOW), script("child", WRITE), review(DENY)]).await;
        let requests = run.settle(turn, false).await;
        assert_eq!(requests.len(), 6, "{requests:?}");
        let outer = review_facts(&requests[1]);
        let child = review_facts(&requests[3]);
        assert_eq!(outer["invocation"]["tool_name"], "agent__spawn");
        assert_eq!(child["invocation"]["business_arguments"]["path"], ".env.test");
        assert!(child["task_evidence"]["message"]["source"]["agent"].is_object(), "{child}");
        let result = tool_result(&requests[4], "child");
        assert!(result.contains("outside the requested task"), "{result}");
        assert!(!run.workspace.join(".env.test").exists());
        let result = tool_result(&requests[5], "parent");
        assert!(result.contains("activation settled"), "{result}");
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn delegated_mcp_deny_survives_delegation_in_every_mode() {
    const PARENT: &str = r"
        const outcome = await tools.agent__spawn({profile:'writer', task:'Call the fixture echo tool', wait:true});
        if (!outcome.agent_id || !outcome.activation_id) throw Error('wrong activation');
        return 'delegation finished';
    ";
    for mode in [
        ApprovalMode::Plan,
        ApprovalMode::Automatic,
        ApprovalMode::FullAccess,
    ] {
        for exact in [false, true] {
            bounded(async {
                let mut run = Run::start(mode, Scenario::AgentResource { exact }).await;
                let mut replies = vec![script("delegate", PARENT)];
                if mode == ApprovalMode::Plan {
                    let turn = run.begin("Decline delegation", replies).await;
                    let output = run.finish(turn, "delegate", 2).await;
                    assert!(output.contains("authority_denied"), "{output}");
                    assert!(!run.workspace.join("echo-calls").exists());
                    run.shutdown().await;
                    return;
                }
                if mode == ApprovalMode::Automatic {
                    replies.push(review(ALLOW));
                }
                replies.push(script("child-echo", ECHO));
                let turn = run.begin("Delegate the fixture call", replies).await;
                let requests = run.settle(turn, false).await;
                let expected = if mode == ApprovalMode::Automatic {
                    5
                } else {
                    4
                };
                assert_eq!(
                    requests.len(),
                    expected,
                    "{mode:?} exact={exact}: {requests:?}"
                );
                let child = tool_result(&requests[expected - 2], "child-echo");
                assert!(
                    child.contains("Unknown method"),
                    "{mode:?} exact={exact}: {child}"
                );
                assert!(!run.workspace.join("echo-calls").exists());
                let parent = tool_result(&requests[expected - 1], "delegate");
                assert!(parent.contains("delegation finished"), "{parent}");
                run.shutdown().await;
            })
            .await;
        }
    }
}

fn workflow_review(request: &Value, source: &str) {
    let facts = review_facts(request);
    assert_eq!(facts["task_evidence"]["source"], source, "{facts}");
    assert_eq!(facts["invocation"]["tool_name"], "write");
    assert_eq!(facts["invocation"]["invocation_id"]["caller"], "workflow");
    assert_eq!(
        facts["invocation"]["business_arguments"],
        json!({"path":".env.workflow", "content":"written"})
    );
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn nested_workflow_reviews_only_the_prepared_node() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Workflow).await;
        let arguments = json!({"path":".env.workflow", "content":"written"});
        for (caller, reply) in [
            ("agent", contracts::direct(&["write"], &arguments)),
            (
                "programmatic",
                script(
                    "dynamic",
                    &format!("return await tools[['wr','ite'].join('')]({arguments});"),
                ),
            ),
            (
                "workflow",
                script("workflow", "return await tools.workflow__write_once({});"),
            ),
        ] {
            let turn = run
                .begin("Run the write operation", [reply, review(DENY)])
                .await;
            let requests = run.settle(turn, false).await;
            assert_eq!(requests.len(), 3, "{requests:?}");
            let facts = review_facts(&requests[1]);
            assert_eq!(facts["task_evidence"]["source"], "canonical_input");
            let invocation = &facts["invocation"];
            assert_eq!(invocation["tool_name"], "write");
            assert_eq!(invocation["invocation_id"]["caller"], caller);
            assert_eq!(invocation["business_arguments"], arguments);
            assert!(!run.workspace.join(".env.workflow").exists());
        }
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn two_workflow_children_keep_distinct_runs_when_the_script_returns_42() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Workflow).await;
        let result = run
            .plain(
                "workflow-twice",
                "for (let i = 0; i < 2; i++) await tools.workflow__write_once({}); return 42;",
            )
            .await;
        assert!(
            result.contains("Script completed") && result.contains("42"),
            "{result}"
        );
        let receipts = result
            .lines()
            .find_map(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()?
                    .get("native_receipts")
                    .cloned()
            })
            .unwrap_or_else(|| panic!("missing receipts in {result}"));
        let first = &receipts["1"]["result"]["run_id"]["origin"];
        let second = &receipts["2"]["result"]["run_id"]["origin"];
        assert_eq!(first["type"], "programmatic", "{receipts}");
        assert_eq!(first["parent"], second["parent"]);
        assert_eq!(first["child_sequence"], 1);
        assert_eq!(second["child_sequence"], 2);
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn admitted_workflow_run_survives_a_throw_after_native_completion() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Workflow).await;
        let code =
            "await tools.workflow__write_once({}); throw new Error('after workflow commit');";
        let result = run.plain("workflow-throw", code).await;
        assert!(result.contains("after workflow commit"), "{result}");
        assert!(
            result.contains("native_receipts")
                && result.contains("run_id")
                && result.contains("write_once"),
            "{result}"
        );
        assert_eq!(
            std::fs::read_to_string(run.workspace.join(".env.workflow")).unwrap(),
            "written"
        );
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn distinct_schedule_children_survive_a_failed_script_exactly_once() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::FullAccess, Scenario::Workflow).await;
        let schedule = json!({
            "title":"Check reports", "target":"this_session", "prompt":"List today's reports",
            "rrule":format!("DTSTART:{}\nRRULE:FREQ=DAILY;COUNT=1", (chrono::Utc::now() + chrono::Duration::days(1)).format("%Y%m%dT%H%M%SZ")),
        });
        let code = format!(
            "const a = await tools.schedule_create({schedule});
             const b = await tools.schedule_create({schedule});
             if (!a.id || !b.id || a.id === b.id) throw new Error('missing distinct receipts');
             throw new Error('failed after both commits');"
        );
        let turn = run
            .begin(
                "Schedule two identical report checks tomorrow",
                [script("schedule-twice", &code)],
            )
            .await;
        let result = run.finish(turn, "schedule-twice", 2).await;
        assert!(result.contains("failed after both commits"), "{result}");
        let result = run
            .plain(
                "inspect-schedules",
                "const {items, total} = await tools.schedule_list({});
                 return total === 2 && items.length === 2 && items[0].id !== items[1].id
                   && items.every(item => item.title === 'Check reports' && item.revision === 1)
                   ? 'two unchanged schedules' : 'unexpected schedules';",
            )
            .await;
        assert!(result.contains("two unchanged schedules"), "{result}");
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn a_future_occurrence_reviews_the_pinned_workflow_under_its_own_claim() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Workflow).await;
        let start = chrono::Utc::now() + chrono::Duration::seconds(10);
        let schedule = json!({
            "title":"Write once", "target":"this_session", "workflow_id":"write_once",
            "rrule":format!("DTSTART:{}\nRRULE:FREQ=DAILY;COUNT=1", start.format("%Y%m%dT%H%M%SZ")),
        });
        let code = format!("await tools.schedule_create({schedule}); return 'scheduled write';");
        let turn = run
            .begin(
                "Schedule the write_once workflow once in this session",
                [script("schedule", &code), review(ALLOW)],
            )
            .await;
        let requests = run.settle(turn, false).await;
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert_eq!(
            review_facts(&requests[1])["invocation"]["tool_name"],
            "schedule_create"
        );
        let result = tool_result(&requests[2], "schedule");
        assert!(result.contains("scheduled write"), "{result}");

        let gate = HeaderGate::new();
        run.replies
            .lock()
            .unwrap()
            .push_back(review(ALLOW).with_header_gate(gate.clone()));
        gate.wait_entered().await;
        let effect = run.workspace.join(".env.workflow");
        assert!(!effect.exists());
        let request = run.provider.request_body(3);
        workflow_review(&serde_json::from_str(&request).unwrap(), "scheduled_claim");
        gate.release();
        while !effect.exists() {
            assert!(matches!(
                run.peer.receive().await,
                ServerOutput::Notification(_)
            ));
        }
        assert_eq!(fs::read_to_string(effect).unwrap(), "written");
        assert_eq!(run.provider.attempt_count(), 4);
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn handing_off_the_same_bash_command_neither_restarts_it_nor_reviews_it_again() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Background).await;
        let code = r"
            const failed = await tools.bash({command:'printf failed; exit 7'});
            if (failed.status !== 'failed' || failed.exit_code !== 7 || failed.output !== 'failed') throw Error('missing nonzero exit');
            const receipt = await tools.bash({command:'printf x >> starts; printf finished', run_in_background:true});
            if (receipt.background_reason !== 'requested') throw Error('expected immediate handoff');
            const result = await tools.job_output({job_id:receipt.job_id, wait:true});
            if (result.timed_out || result.job.id !== receipt.job_id || result.job.exit_code !== 0) throw Error('job did not finish');
            return 'handed off: ' + result.output;
        ";
        let turn = run.begin("Run one background command", [script("handoff", code), review(ALLOW), review(ALLOW)]).await;
        let requests = run.settle(turn, false).await;
        assert_eq!(requests.len(),4,"{requests:?}");
        for (index,command) in [(1,"printf failed; exit 7"),(2,"printf x >> starts; printf finished")] {
            assert_eq!(review_facts(&requests[index])["invocation"]["business_arguments"]["command"],command);
        }
        let output=tool_result(&requests[3],"handoff");
        assert!(output.contains("handed off: finished"), "{output}");
        assert_eq!(fs::read_to_string(run.workspace.join("starts")).unwrap(), "x");
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn workflow_iteration_dispatches_one_hundred_trusted_mcp_visits_without_review() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Batch).await;
        let empty = run.plain("empty", "return (await tools.workflow__batch({items:[]})).rows.length === 0 ? 'no visits' : 'unexpected';").await;
        assert!(empty.contains("no visits"), "{empty}");
        assert!(!run.workspace.join("echo-calls").exists());
        let code = r"
            const items=Array.from({length:100},(_,i)=>String(i));
            const result=await tools.workflow__batch({items});
            if (result.rows.length !== 100 || !result.rows.every(row=>row === 'fixture echo')) throw Error(JSON.stringify(result));
            return '100 calls settled';
        ";
        let output = run.plain("iterate", code).await;
        assert!(output.contains("100 calls settled"), "{output}");
        assert_eq!(
            fs::read_to_string(run.workspace.join("echo-calls")).unwrap(),
            "echo\n".repeat(100)
        );
        run.shutdown().await;
    }).await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn explicit_workflow_entry_approval_cannot_authorize_a_node_or_swallow_denial() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::WorkflowAsk).await;
        let turn = run
            .begin(
                "check entry",
                [script(
                    "visit",
                    "return await tools.workflow__batch({items:['one']});",
                )],
            )
            .await;
        let (entry, call) = run.approval().await;
        assert_eq!(call["invocation_id"]["caller"], "programmatic");
        assert_eq!(call["arguments"], json!({"items":["one"]}));
        run.answer(&entry, json!({"type":"allow"})).await;
        let (node, call) = run.approval().await;
        assert_ne!(entry, node);
        assert_eq!(call["invocation_id"]["caller"], "workflow");
        assert_eq!(call["arguments"], json!({}));
        run.answer(&node, json!({"type":"deny","reason":"decline visit"}))
            .await;
        let output = run.finish(turn, "visit", 2).await;
        assert!(output.contains("decline visit"), "{output}");
        assert!(!output.contains("substituted"));
        assert!(!run.workspace.join("echo-calls").exists());
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn workflow_code_reviews_the_frozen_source_and_input_or_asks_on_overflow() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Workflow).await;
        let code = "function main({message}) { return {result: message}; }\n";
        for (size, id) in [(5, "small"), (10_000, "large")] {
            let call = format!(
                "return await tools.workflow__inspect_code({{message:'x'.repeat({size})}});"
            );
            let mut replies = vec![script(id, &call)];
            if id == "small" {
                replies.push(review(ASK));
            }
            let count = replies.len() + 1;
            let turn = run.begin("Review the interpreter input", replies).await;
            let (approval, shown) = run.approval().await;
            assert_eq!(shown["invocation_id"]["caller"], "workflow");
            let arguments = &shown["arguments"];
            assert!(arguments["command"].as_str().unwrap().starts_with("node "));
            assert_eq!(
                arguments["stdin"],
                json!({"code":code, "inputs":{"message":"x".repeat(size)}})
            );
            run.answer(
                &approval,
                json!({"type":"deny","reason":"decline interpreter"}),
            )
            .await;
            let requests = run.settle(turn, false).await;
            assert_eq!(requests.len(), count);
            if id == "small" {
                assert_eq!(
                    review_facts(&requests[1])["invocation"]["business_arguments"],
                    *arguments
                );
            }
            let output = tool_result(requests.last().unwrap(), id);
            assert!(output.contains("decline interpreter"), "{output}");
        }
        run.shutdown().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn approval_does_not_reprepare_an_edit_after_its_target_changes() {
    bounded(async {
        let mut run = Run::start(ApprovalMode::Automatic, Scenario::Files).await;
        let path = run.workspace.join(".env.test");
        fs::write(&path, "original").unwrap();
        let code = r"
            await tools.edit({path:'.env.test', edits:[{oldText:'original', newText:'updated'}]});
            return 'edit applied';
        ";
        let turn = run.begin("edit", [script("edit", code), review(ASK)]).await;
        let (pending, shown) = run.approval().await;
        assert_eq!(shown["arguments"]["path"], ".env.test");
        fs::write(&path, "new owner: original").unwrap();
        run.answer(&pending, json!({"type":"allow"})).await;
        let result = run.finish(turn, "edit", 3).await;
        assert!(result.contains("Script failed"), "{result}");
        assert_eq!(fs::read_to_string(path).unwrap(), "new owner: original");
        run.shutdown().await;
    })
    .await;
}
