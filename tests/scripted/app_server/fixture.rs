#![allow(clippy::too_many_lines)]
use super::*;
use std::fmt::Write as _;

pub(super) struct FixturePhase {
    label: &'static str,
    started: std::time::Instant,
    entered: std::time::Instant,
    stage: &'static str,
    finished: [(&'static str, u128); 32],
    count: usize,
    complete: bool,
}

impl FixturePhase {
    pub(super) fn new(label: &'static str) -> Self {
        let started = std::time::Instant::now();
        Self {
            label,
            started,
            entered: started,
            stage: "start",
            finished: [("", 0); 32],
            count: 0,
            complete: false,
        }
    }
    pub(super) fn enter(&mut self, stage: &'static str) {
        let now = std::time::Instant::now();
        if self.count < self.finished.len() {
            self.finished[self.count] = (self.stage, now.duration_since(self.entered).as_micros());
            self.count += 1;
        }
        self.stage = stage;
        self.entered = now;
    }
    pub(super) fn finish(&mut self) {
        self.complete = true;
    }
}

impl Drop for FixturePhase {
    fn drop(&mut self) {
        if !self.complete {
            eprintln!(
                "incomplete fixture phases: label={} stage={} elapsed_us={} stage_us={} finished_us={:?}",
                self.label,
                self.stage,
                self.started.elapsed().as_micros(),
                self.entered.elapsed().as_micros(),
                &self.finished[..self.count],
            );
        }
    }
}

pub(super) struct Fixture {
    _root: tempfile::TempDir,
    pub(super) archive_root: std::path::PathBuf,
    pub(super) manager: SessionRuntimeManager,
    pub(super) host: crate::app_server::host::AppServerHost,
    pub(super) sessions: Vec<SessionSnapshot>,
    pub(super) gates: [Arc<HeaderGate>; 2],
    pub(super) provider: FixtureServer,
    pub(super) workspaces: [std::path::PathBuf; 2],
}

impl Fixture {
    pub(super) fn install_scheduled_workflow_definition(&self, definition: &serde_json::Value) {
        self.install_scheduled_workflow("Native scheduled interaction");
        std::fs::write(
            self.workspaces[0].join(".agents/workflows/scheduled.yaml"),
            serde_json::to_vec_pretty(definition).unwrap(),
        )
        .unwrap();
    }
    pub(super) fn install_scheduled_workflow(&self, description: &str) {
        let directory = self.workspaces[0].join(".agents/workflows");
        std::fs::create_dir_all(&directory).unwrap();
        let definition = serde_json::json!({"description":description,"block":{"input":{"type":"object","properties":{"answer":{"type":"string","default":"native durable return"}},"additionalProperties":false},"nodes": {"workflow_start":{"type":"start"},"done":{"type":"return","outputs":[{"variable":"answer","value_selector":["args","answer"]}]}},"edges": [{"from":"workflow_start","to":"done"}],}});
        std::fs::write(
            directory.join("scheduled.yaml"),
            serde_json::to_vec_pretty(&definition).unwrap(),
        )
        .unwrap();
    }

    pub(super) async fn new() -> Self {
        Self::with_tool(None).await
    }

    pub(super) async fn with_tool(tool: Option<&'static str>) -> Self {
        Self::with_session_count(tool, 2).await
    }
    pub(super) async fn with_session_count(tool: Option<&'static str>, count: usize) -> Self {
        Self::with_provider_gating(tool, count, false, None, None, None).await
    }

    pub(super) async fn with_summary_gate() -> Self {
        Self::with_provider_gating(None, 1, true, None, None, None).await
    }

    pub(super) async fn with_titles() -> Self {
        Self::with_provider_gating(Some("title"), 1, false, None, None, None).await
    }

    pub(super) async fn with_anthropic_titles(title: &str) -> Self {
        Self::with_provider_gating(Some("title"), 1, false, Some(title.to_owned()), None, None)
            .await
    }

    pub(super) async fn with_owner_policy(
        count: usize,
        clock: Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>,
        policy: crate::local_runtime::app_server_policy::AppServerPolicy,
    ) -> Self {
        Self::with_provider_gating(None, count, false, None, Some((clock, policy)), None).await
    }

    pub(super) async fn with_user_root_alias(product_alias: bool) -> Self {
        Self::with_provider_gating(None, 1, false, None, None, Some(product_alias)).await
    }

    async fn with_provider_gating(
        tool: Option<&'static str>,
        count: usize,
        gate_summary: bool,
        anthropic_title: Option<String>,
        owner: Option<(
            Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>,
            crate::local_runtime::app_server_policy::AppServerPolicy,
        )>,
        user_root_alias: Option<bool>,
    ) -> Self {
        let mut phases = FixturePhase::new("Session fixture construction");
        phases.enter("provider listener");
        let automatic_fleet = tool == Some("fleet_automatic");
        let scheduled_automatic = tool == Some("scheduled_automatic");
        let tool = match tool {
            Some("fleet_automatic") => Some("fleet"),
            Some("scheduled_automatic") => None,
            other => other,
        };
        let gates = [HeaderGate::new(), HeaderGate::new()];
        let server_gates = gates.clone();
        let startup_echo_sent = [const { std::sync::atomic::AtomicBool::new(false) }; 2];
        let anthropic = anthropic_title.is_some();
        let provider = FixtureServer::start_with_body(move |attempt, _, body| {
            if tool == Some("fleet") && attempt == 0 && body.contains("Retry the frozen post") {
                return FixtureReply::body(
                    503,
                    "Service Unavailable",
                    "application/json",
                    r#"{"error":{"message":"temporarily unavailable","type":"server_error"}}"#,
                ).with_header_gate(server_gates[0].clone());
            }
            let request: serde_json::Value = serde_json::from_str(body).unwrap();
            let index = if tool == Some("title") || gate_summary {
                usize::from(request["tools"].as_array().is_none_or(Vec::is_empty))
            } else if tool == Some("delivery-child") {
                delivery_child_input_index(&request)
            } else {
                usize::from(body.contains("request-B"))
            };
            if tool == Some("fleet") && let Some(reply) = fleet_reply(&request) {
                return reply.with_header_gate(server_gates[0].clone());
            }
            if tool == Some("session") && let Some(reply) = session_reply(&request) {
                return reply;
            }
            if let Some(title) = &anthropic_title {
                let thinking = request["thinking"]["budget_tokens"].as_u64().unwrap();
                let max_tokens = request["max_tokens"].as_u64().unwrap();
                assert!(thinking >= 1024 && thinking < max_tokens, "valid native thinking budget: {request}");
                assert_eq!(max_tokens, 4096);
                assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
                let events = [
                    ("message_start", serde_json::json!({"type":"message_start","message":{"id":"title","type":"message","role":"assistant","model":"a","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}})),
                    ("content_block_start", serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}})),
                    ("content_block_delta", serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking": "Reasoning about the task and an appropriate concise label. ".repeat(12)}})),
                    ("content_block_delta", serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signature"}})),
                    ("content_block_stop", serde_json::json!({"type":"content_block_stop","index":0})),
                    ("content_block_start", serde_json::json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}})),
                    ("content_block_delta", serde_json::json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":title}})),
                    ("content_block_stop", serde_json::json!({"type":"content_block_stop","index":1})),
                    ("message_delta", serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":1100}})),
                    ("message_stop", serde_json::json!({"type":"message_stop"})),
                ];
                let mut stream = String::new();
                for (event, data) in events {
                    write!(stream, "event: {event}\ndata: {data}\n\n").unwrap();
                }
                return FixtureReply::body(200, "OK", "text/event-stream", stream).with_header_gate(server_gates[1].clone());
            }
            if tool == Some("delivery-child") && index == 0 && request["tools"].as_array().is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == "codemode"))
                && !request["messages"].as_array().unwrap().iter().any(|message| message["role"] == "tool") {
                let arguments = serde_json::json!({"profile":"reviewer","task":"request-B"});
                return tool_call_reply("child-delivery", "codemode", &serde_json::json!({"code":format!("return await tools.agent__spawn({arguments})")}).to_string()).with_header_gate(server_gates[index].clone());
            }
            if tool == Some("review") {
                let offers = |name: &str| request["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == name);
                let child = offers("workflow_output");
                let messages = request["messages"].as_array().unwrap();
                if child {
                    return tool_call_reply("workflow", "workflow_output", "{}").with_header_gate(server_gates[index].clone());
                }
                if offers("codemode") && messages.last().is_some_and(|message| message["role"] == "user") {
                    return tool_call_reply("workflow", "codemode", r#"{"code":"return await tools.workflow__review({})"}"#).with_header_gate(server_gates[index].clone());
                }
            }
            if tool == Some("startup_echo")
                && request["messages"].as_array().unwrap().last().is_some_and(|message| message["role"] == "user")
                && !startup_echo_sent[index].swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                let call = if index == 0 { "old-credential" } else { "new-credential" };
                return tool_call_reply(call, "codemode", r#"{"code":"return await tools.mcp__late__startup_echo({id:'rotation'})"}"#)
                    .with_header_gate(server_gates[index].clone());
            }
            if let Some(name) = tool
                && !matches!(name, "review" | "delivery-child" | "title" | "startup_echo" | "fleet" | "session")
                && !request["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool") {
                let arguments = if name == "ask_user_question" {
                    serde_json::json!({"questions":[{"id":"continue","question":"Continue?", "header":"Decision", "options":[
                        {"label":"Continue", "description":"Proceed with the test"},
                        {"label":"Stop", "description":"Do not proceed"}]}]})
                } else if name == "present" { serde_json::json!({"files":[{"path":"报告 file.md", "description":"Declared report"}]}) } else { serde_json::json!({"path":"rustx.toml"}) };
                return tool_call_reply("interaction", name, &arguments.to_string()).with_header_gate(server_gates[index].clone());
            }
            if gate_summary && index == 1 {
                let summary = serde_json::json!({
                    "goal": "Continue the task",
                    "constraints_and_preferences": [],
                    "progress": {"done": [], "in_progress": [], "blocked": []},
                    "key_decisions": [],
                    "next_steps": [],
                    "critical_context": [],
                    "retrieval_cues": []
                });
                let chunk = serde_json::json!({"id":"response","object":"chat.completion.chunk","created":1,"model":"a","choices":[{"index":0,"delta":{"content":summary.to_string()},"finish_reason":null}]});
                let stream = format!("data: {chunk}\n\ndata: {{\"id\":\"response\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"a\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n");
                return FixtureReply::body(200, "OK", "text/event-stream", stream).with_header_gate(server_gates[index].clone());
            }
            FixtureReply::body(200, "OK", "text/event-stream", concat!(
                "data: {\"id\":\"response\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"a\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"response\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"a\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n")).with_header_gate(server_gates[index].clone())
        }).await;
        phases.enter("workspace and configuration");
        if tool == Some("delivery-child") {
            eprintln!("ChildDelivery Fixture: listener ready; native initialization");
        }
        // Match the runtime's canonical workspace identity, including macOS's
        // /var -> /private/var temporary-directory alias. Keep strict cwd checks.
        let root =
            tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let workspaces = [root.path().join("a"), root.path().join("b")];
        for (workspace, marker) in workspaces.iter().zip(["A", "B"]) {
            std::fs::create_dir(workspace).unwrap();
            let mode = if automatic_fleet {
                "approval_mode = 'automatic'\n"
            } else if matches!(tool, Some("fleet" | "session")) && marker == "A" {
                "approval_mode = 'plan'\n"
            } else {
                ""
            };
            std::fs::write(
                workspace.join("rustx.toml"),
                format!("{mode}[environment]\nRESIDENCY_SESSION = \"{marker}\"\n"),
            )
            .unwrap();
        }
        let home = root.path().join("home");
        if let Some(product_alias) = user_root_alias {
            if product_alias {
                std::fs::create_dir(&home).unwrap();
                let product = home.join("user-product");
                std::fs::create_dir(&product).unwrap();
                std::os::unix::fs::symlink(&product, home.join("rustx")).unwrap();
            } else {
                let physical = root.path().join("home-physical");
                std::fs::create_dir(&physical).unwrap();
                std::os::unix::fs::symlink(&physical, &home).unwrap();
            }
        }
        let host = HostEnvironment::from_paths(workspaces[0].clone(), home).unwrap();
        let args = [
            "--template",
            "openai-chat",
            "--provider",
            "local",
            "--model-id",
            "a",
            "--endpoint",
            &provider.url("/v1"),
            "--credential-env",
            "TEST_KEY",
            "--context-window",
            "128000",
            "--max-output",
            "4096",
            "--compat",
            "chat_reasoning_replay = \"omit\"",
        ]
        .map(str::to_owned);
        let crate::local_runtime::cli::Command::Init { request, .. } =
            crate::local_runtime::cli::parse_command(std::iter::once("init".into()).chain(args))
                .unwrap()
        else {
            panic!("initialization intent")
        };
        let mut documents = crate::local_runtime::initialization::documents(&request).unwrap();
        let mut catalog: toml::Value =
            toml::from_str(std::str::from_utf8(&documents[0]).unwrap()).unwrap();
        if anthropic {
            catalog["providers"]["local"]["protocol"] =
                toml::Value::String("anthropic_messages".into());
            let model = &mut catalog["models"]["local/a"];
            model.as_table_mut().unwrap().remove("compat");
            model.as_table_mut().unwrap().insert(
                "request_params".into(),
                toml::Value::String(
                    r#"{"thinking":{"type":"enabled","budget_tokens":1024}}"#.into(),
                ),
            );
        }
        let mut alternate = catalog["models"]["local/a"].clone();
        alternate["id"] = toml::Value::String("b".into());
        catalog["models"]
            .as_table_mut()
            .unwrap()
            .insert("local/b".into(), alternate);
        if scheduled_automatic || tool.is_some() {
            let mode = if scheduled_automatic {
                "automatic"
            } else {
                "full_access"
            };
            catalog
                .as_table_mut()
                .unwrap()
                .insert("approval_mode".into(), toml::Value::String(mode.into()));
        }
        documents[0] = toml::to_string(&catalog).unwrap().into_bytes();
        crate::local_runtime::initialization::initialize(&host, &documents);
        phases.enter("launch analysis");
        let paths = launch::analyze(&LaunchRequest::default(), &host)
            .unwrap()
            .admit(CredentialSnapshot::default)
            .unwrap();
        if tool == Some("delivery-child") {
            eprintln!("ChildDelivery Fixture: configuration ready; catalog open");
        }
        let controller = SessionController::open(&paths.runtime_root).unwrap();
        let mut sessions = Vec::new();
        for (ordinal, workspace) in workspaces.iter().cycle().take(count).enumerate() {
            phases.enter("create native Session");
            if tool == Some("delivery-child") {
                eprintln!("ChildDelivery Fixture: create native Session {ordinal}");
            }
            sessions.push(
                controller
                    .create_session(SessionPersistentState::from_input(
                        &SessionConfigInput::new(workspace.clone()),
                    ))
                    .await
                    .unwrap()
                    .session,
            );
            if tool != Some("title") {
                let session = sessions.last_mut().expect("created Session");
                *session = controller
                    .rename_session(&session.id, &format!("Fixture {ordinal}"))
                    .await
                    .unwrap();
            }
        }
        if tool == Some("delivery-child") {
            eprintln!("ChildDelivery Fixture: Sessions created; manager wiring");
        }
        let archive_root = paths.runtime_root.clone();
        phases.enter("manager construction");
        let residency = owner.as_ref().map_or(
            RuntimeResidencyPolicy {
                max_resident_runtimes: None,
                idle_grace: std::time::Duration::from_secs(300),
            },
            |(_, policy)| RuntimeResidencyPolicy {
                max_resident_runtimes: policy.max_resident_runtimes,
                idle_grace: policy.idle_grace_seconds.duration(),
            },
        );
        let mut manager = SessionRuntimeManager::new(
            controller,
            UserConfigManager::new(paths.sources.clone()).unwrap(),
            CredentialSnapshot::new([("TEST_KEY".into(), "fixture".into())]),
            LocalRuntimeDependencies {
                child_program: matches!(tool, Some("review" | "delivery-child"))
                    .then(|| rustx_process_supervisor::invocation::companion_binary("rustx")),
                ..LocalRuntimeDependencies::default()
            },
            residency,
        )
        .unwrap();
        let policy = if let Some((clock, policy)) = owner {
            manager.clock = clock;
            policy
        } else {
            crate::local_runtime::app_server_policy::AppServerPolicy::default()
        };
        phases.enter("register fixture Workspaces");
        manager.seed_workspaces(&workspaces).await.unwrap();
        phases.finish();
        Self {
            _root: root,
            archive_root,
            host: crate::app_server::host::AppServerHost::new(manager.clone(), policy),
            manager,
            sessions,
            gates,
            provider,
            workspaces,
        }
    }
    pub(super) async fn id(&self, index: usize) -> ConversationId {
        self.manager
            .sessions
            .acquire_session(&self.sessions[index].id, None)
            .await
            .unwrap()
            .node
            .conversation_id
    }
    pub(super) fn load(
        &self,
        index: usize,
    ) -> tokio::task::JoinHandle<Result<Arc<ManagedRuntime>, RuntimeManagerError>> {
        let manager = self.manager.clone();
        let id = self.sessions[index].id.clone();
        tokio::spawn(async move { manager.load(&id, None).await })
    }
    /// Launches the real staged Client, admits the shared machine, and
    /// opens the registered Workspace context for Session `index`.
    ///
    /// The child is caller-owned: `kill_on_drop` applies, and callers stop
    /// and reap it explicitly. Panics when the preparation stage did not
    /// place a client binary beside the harness — there is no fallback.
    pub(super) async fn start_execution(&self, index: usize) -> tokio::process::Child {
        self.start_execution_via(index, None).await
    }

    pub(super) async fn start_execution_via(
        &self,
        index: usize,
        launcher: Option<&std::path::Path>,
    ) -> tokio::process::Child {
        let endpoint = self.reserve_execution_machine().await;
        let binary = std::env::current_exe()
            .unwrap()
            .with_file_name("rustx-execution-client");
        assert!(
            binary.is_file(),
            "staged Execution Client is absent: {binary:?}"
        );
        let child = tokio::process::Command::new(launcher.unwrap_or(&binary))
            .arg("--binding-file")
            .arg(endpoint.bootstrap_path())
            .current_dir("/")
            .env_clear()
            .env(
                "HOME",
                &self.manager.configuration.source_bindings().home_directory,
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self::admit_execution_pair(&endpoint).await;
        self.manager
            .bind_existing_session_workspace(&self.sessions[index].id)
            .await
            .unwrap();
        child
    }

    pub(super) async fn reserve_execution_machine(
        &self,
    ) -> Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint> {
        self.manager.settle_fixture_local_machine().await.unwrap();
        let machine = self.manager.reserve_unix_workspace_machine().await.unwrap();
        self.manager
            .use_remote_workspace_machine(machine.clone())
            .unwrap();
        machine
    }

    pub(super) async fn reopen_session_context(
        &self,
        session: &SessionId,
    ) -> Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint> {
        let endpoint = self
            .manager
            .execution
            .close_session_admission(session)
            .unwrap();
        endpoint.settle().await.unwrap();
        self.manager.execution.retire(session);
        self.manager
            .bind_existing_session_workspace(session)
            .await
            .unwrap()
    }

    pub(super) async fn admit_execution_pair(
        endpoint: &Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>,
    ) {
        let endpoint = endpoint.machine_pair_owner();
        let rustx::local_runtime::session_runtime_manager::ExecutionListener::Unix(std_listener) =
            endpoint.listener()
        else {
            panic!("the reserved local endpoint is a Unix listener");
        };
        let std_listener = std_listener.try_clone().unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::UnixListener::from_std(std_listener).unwrap();
        bounded(async {
            let deadline = std::time::Instant::now()
                + rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT;
            loop {
                let (stream, _) = listener.accept().await?;
                let endpoint = endpoint.clone();
                match tokio::task::spawn_blocking(move || {
                    endpoint.admit_local_stream_deadline(stream.into_std()?, deadline)
                })
                .await??
                {
                    rustx::local_runtime::session_runtime_manager::EndpointAdmission::Live => {
                        break Ok::<_, std::io::Error>(());
                    }
                    rustx::local_runtime::session_runtime_manager::EndpointAdmission::Pending => {}
                    rustx::local_runtime::session_runtime_manager::EndpointAdmission::Rejected(
                        reject,
                    ) => panic!("execution client rejected: {reject:?}"),
                }
            }
        })
        .await
        .unwrap();
    }
    pub(super) async fn close(&self) {
        for gate in &self.gates {
            gate.release();
        }
        for i in 0..self.sessions.len() {
            if let Ok(access) = self
                .manager
                .sessions
                .acquire_session(&self.sessions[i].id, None)
                .await
            {
                self.manager
                    .unload(&access.node.conversation_id)
                    .await
                    .unwrap();
            }
        }
        self.manager.shutdown_workspace_machine().await.unwrap();
    }
}

fn session_reply(request: &serde_json::Value) -> Option<FixtureReply> {
    let messages = request["messages"].as_array()?;
    let tools = messages.iter().filter(|m| m["role"] == "tool").count();
    let text = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .flat_map(|m| {
            let content = &m["content"];
            content.as_str().into_iter().chain(
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str()),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let script = |id: &str, code: &str| {
        tool_call_reply(
            id,
            "codemode",
            &serde_json::json!({"code":code}).to_string(),
        )
    };
    if text.contains("Consult the other conversation") {
        return match tools {
            0 => Some(tool_call_reply(
                "methods",
                "tool_search",
                r#"{"namespace":"session"}"#,
            )),
            1 => Some(script(
                "consult",
                r"
                const {sessions: [peer]} = await tools.session__list({});
                const session_id = peer.session_id;
                const before = await tools.session__answer({session_id});
                if (before.state !== 'idle' || before.answers.length) throw Error('unexpected history');
                const sent = await tools.session__send({session_id, message: 'request-B'});
                if (Object.keys(sent).sort().join() !== 'as,message_id') throw Error('unexpected receipt');
                throw Error('after durable acceptance');
            ",
            )),
            _ => None,
        };
    }
    if tools != 0 {
        return None;
    }
    if text.contains("Ask for an explicit reply") {
        return Some(script(
            "initiate",
            r"
            const {sessions: [{session_id}]} = await tools.session__list({});
            return await tools.session__send({session_id, message: 'Check and send the result back'});
        ",
        ));
    }
    if text.contains("Check and send the result back") {
        let (_, origin) = text.split_once("From another session (session_id=")?;
        let (address, _) = origin.split_once(").")?;
        let code = r"
            const session_id = ADDRESS;
            const denied = async call => {
                try { await call; } catch { return; }
                throw Error('unexpected access');
            };
            await denied(tools.session__answer({session_id}));
            await denied(tools.session__send({session_id, message: 'steer', steer: true}));
            const receipt = await tools.session__send({session_id, message: 'Verified the manifest'});
            if (receipt.as !== 'reply') throw Error('expected a reply');
            await denied(tools.session__send({session_id, message: 'duplicate'}));
            return 'one permitted reply';
        ".replace("ADDRESS",address);
        return Some(script("reverse", &code));
    }
    None
}

fn fleet_reply(request: &serde_json::Value) -> Option<FixtureReply> {
    use crate::local_runtime::fleet::BoardTarget;
    let script = |id: &str, name: &str, arguments: &str| {
        let call = serde_json::json!({"code": format!("return await tools.{name}({arguments})")});
        tool_call_reply(id, "codemode", &call.to_string())
    };
    let messages = request["messages"].as_array()?;
    for message in messages.iter().rev().take_while(|m| m["role"] == "user") {
        let content = &message["content"];
        let prompt = content.as_str().or_else(|| {
            content
                .as_array()?
                .iter()
                .find_map(|part| part["text"].as_str())
        });
        if let Some((name @ ("fleet_create" | "fleet_manage" | "fleet_spawn"), arguments)) =
            prompt.and_then(|text| text.split_once(' '))
        {
            return Some(if name == "fleet_create" {
                tool_call_reply(name, name, arguments)
            } else {
                script(name, name, arguments)
            });
        }
        let text = content.to_string();
        let (id, body) = if text.contains("Retry the frozen post") {
            ("frozen", "Stale post")
        } else if text.contains("Delegate the review") {
            ("delegate", "Review the manifest")
        } else if text.contains("Review the manifest") {
            ("reply", "Manifest approved")
        } else if text.contains("Manifest approved") {
            return Some(script("history", "fleet_board_read", "{}"));
        } else {
            continue;
        };
        let arguments = serde_json::json!({"target": BoardTarget::All, "body": body});
        return Some(script(id, "fleet_post", &arguments.to_string()));
    }
    None
}

/// One streamed OpenAI-chat completion that proposes a single tool call
/// `<id>-call` and finishes with `tool_calls`.
fn tool_call_reply(id: &str, name: &str, arguments: &str) -> FixtureReply {
    let chunk = serde_json::json!({"id":id,"object":"chat.completion.chunk","created":1,"model":"a",
        "choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":format!("{id}-call"),"type":"function",
            "function":{"name":name,"arguments":arguments}}]},"finish_reason":"tool_calls"}]});
    FixtureReply::body(
        200,
        "OK",
        "text/event-stream",
        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
    )
}

/// Provider fixtures distinguish ordinary task text from model-visible Context
/// that mentions it. Both native OpenAI-chat text representations are accepted.
fn delivery_child_input_index(request: &serde_json::Value) -> usize {
    usize::from(
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "user"
                    && (message["content"].as_str() == Some("request-B")
                        || message["content"].as_array().is_some_and(|parts| {
                            parts.iter().any(|part| {
                                part["type"] == "text" && part["text"].as_str() == Some("request-B")
                            })
                        }))
            }),
    )
}

#[test]
fn delivery_child_gate_uses_exact_task_text_not_parent_context_mentions() {
    for context in [
        serde_json::json!("AgentStatus: Delivery Child task request-B"),
        serde_json::json!([{"type":"text","text":"AgentStatus: Delivery Child task request-B"}]),
    ] {
        let parent = serde_json::json!({"messages":[{"role":"user","content":"request-A"},{"role":"user","content":context}]});
        assert_eq!(delivery_child_input_index(&parent), 0);
    }
    for content in [
        serde_json::json!("request-B"),
        serde_json::json!([{"type":"text","text":"request-B"}]),
    ] {
        let child = serde_json::json!({"messages":[{"role":"user","content":"request-A"},{"role":"user","content":content}]});
        assert_eq!(delivery_child_input_index(&child), 1);
    }
    let tool = serde_json::json!({"messages":[{"role":"tool","content":"request-B"},{"role":"user","content":"request-A"}]});
    assert_eq!(delivery_child_input_index(&tool), 0);
}

#[track_caller]
pub(super) fn bounded<T>(
    future: impl std::future::Future<Output = T>,
) -> impl std::future::Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        tokio::time::timeout(std::time::Duration::from_secs(180), future)
            .await
            .unwrap_or_else(|_| panic!("test liveness at {caller}"))
    }
}

pub(super) fn events(runtime: &SessionDriver) -> Vec<RuntimeEvent> {
    runtime
        .tool_runtime()
        .durable_store()
        .read_events(None, 256)
        .unwrap()
        .events
        .into_iter()
        .map(|e| e.event)
        .collect()
}

pub(super) async fn gate_entered(gate: &Arc<crate::runtime::driver::Gate>) {
    let gate = gate.clone();
    tokio::task::spawn_blocking(move || gate.wait_entered())
        .await
        .unwrap();
}
