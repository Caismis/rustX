mod measure;

use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::{Arc, Mutex};

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rustx::app_server::protocol::{AttachmentTarget, Method};
use rustx::runtime::identity::AttemptId;
use rustx::tools::mcp::fixture::FixtureServer as McpFixture;
use serde_json::json;
use tokio_util::task::AbortOnDropHandle;

use super::app_server_conformance::AppServerConformanceDriver as _;
use super::{
    CODE_MODE_WORKER, Child, Command, Fixture, attach, await_admission, bounded, driver,
    grant_environment_roots, initialize_client, installed_binary, isolated_server_bin,
    remote_exec_command, result, settled, staged_client_command, start_turn, terminate,
};
use crate::common::{FixtureReply, FixtureServer, sse_fixture};

const ECHO_CODE: &str = r"
    const marker = await tools.read({path: 'marker'});
    const result = await tools.mcp__fixture__echo({});
    const echoed = result.content[0].text;
    if (echoed !== 'x'.repeat(echoed.length)) throw new Error('corrupt echo');
    store('receipt', {marker, bytes: echoed.length});
    return load('receipt').marker.trim() + ' / ' + echoed.length;
";

struct InstalledRun {
    server: Child,
    execution: Child,
    client: driver::Driver,
    target: AttachmentTarget,
    provider: FixtureServer,
    next_reply: Arc<Mutex<Option<FixtureReply>>>,
    client_scratch: std::path::PathBuf,
    _mcp_server: AbortOnDropHandle<()>,
    bin: tempfile::TempDir,
    _fixture: Fixture,
}

pub(super) fn code_mode_reply(id: &str, code: &str) -> FixtureReply {
    let response = json!({
        "id": "installed-code-mode", "object": "chat.completion.chunk", "created": 1,
        "model": "test", "choices": [{
            "index": 0, "finish_reason": "tool_calls", "delta": {
                "role": "assistant", "tool_calls": [{
                    "index": 0, "id": id, "type": "function", "function": {
                        "name": "codemode", "arguments": json!({"code": code}).to_string()
                    }
                }]
            }
        }]
    });
    FixtureReply::body(
        200,
        "OK",
        "text/event-stream",
        format!("data: {response}\n\ndata: [DONE]\n\n"),
    )
}

impl InstalledRun {
    async fn start(mcp: McpFixture, missing_worker: bool) -> Self {
        let installed_worker =
            installed_binary("rustx-server", CODE_MODE_WORKER).expect("extracted release archives");
        let next_reply = Arc::new(Mutex::new(None));
        let reply = next_reply.clone();
        let provider = FixtureServer::start(move |_, _| {
            reply
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| sse_fixture("openai_chat", "plain_text.sse"))
        })
        .await;
        let service = StreamableHttpService::<McpFixture, LocalSessionManager>::new(
            move || Ok(mcp.clone()),
            std::sync::Arc::default(),
            StreamableHttpServerConfig::default().with_json_response(true),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mcp_server = AbortOnDropHandle::new(tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
                .await
                .unwrap();
        }));

        let fixture = Fixture::new().await;
        let workspace = fixture.root.path().join("a");
        let marker = workspace.join("marker");
        std::fs::write(&marker, "installed workspace").unwrap();
        grant_environment_roots(&fixture, &[workspace]);
        let home = fixture.root.path().join("home/rustx");
        let catalog = home.join("rustx.toml");
        let defaults = std::fs::read_to_string(&catalog)
            .unwrap()
            .replace("http://127.0.0.1:9/v1", &provider.url("/v1"));
        let mut config: toml::Value = toml::from_str(&defaults).unwrap();
        config
            .as_table_mut()
            .unwrap()
            .insert("approval_mode".into(), "full_access".into());
        config["agent"]["tools"] = toml::Value::try_from(json!({
            "mode": "code_only",
            "native": {"read": "direct", "write": "code_mode"},
            "sources": {"fixture": {"exposure": "code_mode", "selection": ["echo", "slow"]}}
        }))
        .unwrap();
        std::fs::write(&catalog, toml::to_string_pretty(&config).unwrap()).unwrap();
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        std::fs::write(
            home.join(".agents/mcp.toml"),
            format!("[mcp_servers.fixture]\nurl = \"http://{address}/mcp\"\n"),
        )
        .unwrap();

        let (bin, executable) = isolated_server_bin();
        let launchers = fixture.root.path().join("launchers");
        std::fs::create_dir(&launchers).unwrap();
        let launcher = launchers.join("rustx-server");
        symlink(executable, &launcher).unwrap();
        if missing_worker {
            std::fs::remove_file(bin.path().join(CODE_MODE_WORKER)).unwrap();
            symlink(installed_worker, launchers.join(CODE_MODE_WORKER)).unwrap();
        }
        let private = fixture.root.path().join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bootstrap = private.join("bootstrap");
        let session = &fixture.sessions[0];
        let mut server =
            remote_exec_command(&launcher, &fixture, Some(session.as_str()), &bootstrap)
                .env("PATH", &launchers)
                .env("TEST_KEY", "fixture")
                .spawn()
                .unwrap();
        let client = driver::jsonl(server.stdout.take().unwrap(), server.stdin.take().unwrap());
        initialize_client(&client).await;
        let client_scratch = fixture.root.path().join("client-scratch");
        std::fs::create_dir(&client_scratch).unwrap();
        let execution = Command::from(staged_client_command(&bootstrap))
            .env("TMPDIR", &client_scratch)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        await_admission(&client, session, &marker).await;
        let target = attach(&client, session.clone(), 2).await;
        Self {
            server,
            execution,
            client,
            target,
            provider,
            next_reply,
            client_scratch,
            _mcp_server: mcp_server,
            bin,
            _fixture: fixture,
        }
    }

    async fn begin_script(&self, id: &str, code: &str) -> AttemptId {
        *self.next_reply.lock().unwrap() = Some(code_mode_reply(id, code));
        start_turn(&self.client, &self.target, id).await
    }

    async fn script(&self, id: &str, code: &str) -> String {
        let before = self.provider.attempt_count();
        let turn = self.begin_script(id, code).await;
        // Keep the driver's bounded notification queue flowing across turns.
        let settlement = settled(&self.client, &self.target);
        tokio::pin!(settlement);
        let state = loop {
            tokio::select! {
                state = &mut settlement => break state,
                _ = self.client.next_notification() => {}
            }
        };
        assert_eq!(state["attempt"]["attempt_id"], turn.as_str(), "{state}");
        assert_eq!(
            state["attempt"]["phase"]["outcome"]["type"], "completed",
            "{state}"
        );
        assert!(
            state["messages"].to_string().contains("Hello world"),
            "{state}"
        );
        assert_eq!(self.provider.attempt_count(), before + 2, "{state}");
        let request = |index| -> serde_json::Value {
            serde_json::from_str(&self.provider.request_body(usize::try_from(index).unwrap()))
                .unwrap()
        };
        let initial = request(before);
        let response = request(before + 1);
        let tools = initial["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1, "{tools:?}");
        assert_eq!(tools[0]["function"]["name"], "codemode");
        assert_eq!(response["tools"], initial["tools"]);
        let tool = response["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
            .unwrap_or_else(|| panic!("missing Code Mode result for {id}: {response}"));
        tool["content"].as_str().unwrap().to_owned()
    }

    async fn shutdown(mut self) {
        result(
            &self.client,
            Method::SessionDetach {
                target: self.target,
            },
        )
        .await;
        self.client.close().await;
        terminate(&self.server);
        let output = self.server.wait_with_output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(self.execution.wait().await.unwrap().success());
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and release/conformance.py --process-harness"]
async fn uses_the_installed_server_companions_and_reports_a_missing_worker() {
    bounded(async {
        for missing_worker in [false, true] {
            let calls = tempfile::NamedTempFile::new().unwrap();
            // Larger than a worker IPC frame and the model preview. The script must
            // receive the complete typed MCP result without replaying the call.
            let bytes = rustx_execution_protocol::MAX_ENCODED_FRAME_BYTES + 1;
            let mcp = McpFixture {
                result_bytes: Some(bytes),
                echo_call_count_file: Some(calls.path().to_owned()),
                ..McpFixture::default()
            };
            let run = InstalledRun::start(mcp, missing_worker).await;
            let content = run.script("installed-worker", ECHO_CODE).await;
            if missing_worker {
                let path = run.bin.path().join(CODE_MODE_WORKER);
                assert!(
                    content.contains(&format!(
                        "Code Mode worker executable is missing at {}",
                        path.display()
                    )),
                    "{content}"
                );
            } else {
                assert!(content.contains("Script completed"), "{content}");
                assert!(
                    content.contains(&format!("installed workspace / {bytes}")),
                    "{content}"
                );
                assert!(!content.contains(&"x".repeat(100)), "{content}");
                check_failed_script(&run, bytes).await;
                check_full_output(&run).await;
            }
            let expected_calls = if missing_worker { "" } else { "echo\n" };
            assert_eq!(
                std::fs::read_to_string(calls.path()).unwrap(),
                expected_calls
            );
            run.shutdown().await;
        }
    })
    .await;
}

async fn check_failed_script(run: &InstalledRun, bytes: usize) {
    let code = r"
        store('receipt', null);
        await tools.write({path: 'effect', content: 'survived'});
        text('before exception');
        throw new Error('installed exception');
    ";
    let failure = run.script("installed-failure", code).await;
    assert!(failure.contains("Script failed"), "{failure}");
    assert!(!failure.contains("Script completed"), "{failure}");
    assert!(failure.contains("before exception"), "{failure}");
    assert!(failure.contains("installed exception"), "{failure}");

    let code = r"
        const receipt = load('receipt');
        const effect = await tools.read({path: 'effect'});
        return receipt.marker.trim() + ' / ' + receipt.bytes + ' / ' + effect.trim();
    ";
    let recovered = run.script("installed-recovery", code).await;
    assert!(recovered.contains("Script completed"), "{recovered}");
    assert!(
        recovered.contains(&format!("installed workspace / {bytes} / survived")),
        "{recovered}"
    );
}

async fn check_full_output(run: &InstalledRun) {
    let code = r#"// @options: {"max_output_tokens":256}
        const pad = '0123456789abcdef'.repeat(512);
        return 'spill-start' + pad + 'spill-middle' + pad + 'spill-end';
    "#;
    let preview = run.script("installed-spill", code).await;
    assert!(preview.contains("Script completed"), "{preview}");
    assert!(
        preview.contains("spill-start") && preview.contains("spill-end"),
        "{preview}"
    );
    assert!(!preview.contains("spill-middle"), "{preview}");

    // Match the advertised path to a real file under the Client's private TMPDIR.
    let path = ignore::WalkBuilder::new(&run.client_scratch)
        .standard_filters(false)
        .build()
        .map(|entry| entry.unwrap().into_path())
        .find(|path| path.is_file() && preview.contains(path.to_str().unwrap()))
        .unwrap_or_else(|| panic!("missing Client output path: {preview}"));
    let code = format!(
        r"
        const full = await tools.read({{path: {}}});
        const pad = '0123456789abcdef'.repeat(512);
        if (!full.includes('spill-start' + pad + 'spill-middle' + pad + 'spill-end'))
            throw new Error('incomplete output');
        return 'verified full output';
    ",
        json!(path)
    );
    let read_back = run.script("installed-read-back", &code).await;
    assert!(read_back.contains("Script completed"), "{read_back}");
    assert!(read_back.contains("verified full output"), "{read_back}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires extracted release archives and release/conformance.py --process-harness"]
async fn cancellation_reaps_the_installed_worker_before_turn_settlement() {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    use rustx::app_server::protocol::{MethodResult, Response};

    use super::rpc;

    bounded(async {
        let mcp = McpFixture::default();
        let started = mcp.slow_started.clone();
        let cancelled = mcp.cancel_observed.clone();
        let run = InstalledRun::start(mcp, false).await;
        let code = r"
            store('pending', true);
            return await tools.mcp__fixture__slow({});
        ";
        let turn_id = run.begin_script("installed-cancel", code).await;
        let worker = run.bin.path().join(CODE_MODE_WORKER);
        let supervisor = run.bin.path().join("interactive-supervisor");
        let (state, pids) = {
            let settlement = settled(&run.client, &run.target);
            tokio::pin!(settlement);
            tokio::select! {
                () = started.notified() => {}
                state = &mut settlement => panic!("settled before MCP started: {state}"),
            }

            let pids = descendants(run.server.id().unwrap());
            assert_eq!(
                pids.iter().filter(|(_, exe)| *exe == worker).count(),
                1,
                "{pids:?}"
            );
            assert_eq!(
                pids.iter().filter(|(_, exe)| *exe == supervisor).count(),
                2,
                "{pids:?}"
            );
            // The pending settlement probe uses the request ID reserved by result().
            let response = rpc(
                &run.client,
                101,
                Method::TurnCancel {
                    target: run.target.clone(),
                    turn_id: turn_id.clone(),
                },
            )
            .await;
            let Response::Success(response) = response else {
                panic!("installed Server rejected the interrupt: {response:?}");
            };
            let MethodResult::CancellationAccepted { attempt_id } = response.result else {
                panic!("unexpected interrupt result: {:?}", response.result);
            };
            assert_eq!(attempt_id, turn_id);
            (settlement.await, pids)
        };
        assert_eq!(state["attempt"]["attempt_id"], turn_id.as_str());
        assert_eq!(
            state["attempt"]["phase"]["outcome"]["type"], "cancelled",
            "{state}"
        );
        for (pid, exe) in pids
            .into_iter()
            .filter(|(_, exe)| *exe == worker || *exe == supervisor)
        {
            assert_eq!(
                kill(Pid::from_raw(pid), None),
                Err(Errno::ESRCH),
                "{exe:?} {pid} was not reaped before settlement"
            );
        }
        cancelled.notified().await;
        assert_eq!(run.provider.request_bodies().len(), 1);
        let code = r"
            if (load('pending') !== undefined) throw new Error('cancelled write committed');
            return 'cancelled write discarded';
        ";
        let recovered = run.script("installed-after-cancel", code).await;
        assert!(recovered.contains("Script completed"), "{recovered}");
        assert!(
            recovered.contains("cancelled write discarded"),
            "{recovered}"
        );
        run.shutdown().await;
    })
    .await;
}

#[cfg(target_os = "linux")]
pub(super) fn descendants(server: u32) -> Vec<(i32, std::path::PathBuf)> {
    let mut remaining = vec![i32::try_from(server).unwrap()];
    let mut processes = Vec::new();
    while let Some(parent) = remaining.pop() {
        let Ok(threads) = std::fs::read_dir(format!("/proc/{parent}/task")) else {
            continue;
        };
        for thread in threads.flatten() {
            let Ok(children) = std::fs::read_to_string(thread.path().join("children")) else {
                continue;
            };
            for pid in children
                .split_whitespace()
                .map(|pid| pid.parse::<i32>().unwrap())
            {
                if let Ok(executable) = std::fs::read_link(format!("/proc/{pid}/exe")) {
                    processes.push((pid, executable));
                }
                remaining.push(pid);
            }
        }
    }
    processes
}
