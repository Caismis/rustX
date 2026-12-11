use std::os::unix::fs::{PermissionsExt, symlink};

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rustx::app_server::protocol::{AttachmentTarget, Method};
use rustx::tools::mcp::fixture::FixtureServer as McpFixture;
use serde_json::json;
use tokio_util::task::AbortOnDropHandle;

use super::{
    CODE_MODE_WORKER, Child, Command, Fixture, attach, await_admission, bounded, driver,
    grant_environment_roots, initialize_client, installed_binary, isolated_server_bin,
    remote_exec_command, result, settled, staged_client_command, start_turn, terminate,
};
use crate::common::{FixtureReply, FixtureServer, sse_fixture};

const ECHO_CODE: &str = r"
    const result = await tools.call({source: 'fixture', tool: 'echo'}, {});
    return result.content[0].text.toUpperCase() + ' / ' + (6 * 7).toString(16);
";

struct InstalledRun {
    server: Child,
    execution: Child,
    client: driver::Driver,
    target: AttachmentTarget,
    provider: FixtureServer,
    _mcp_server: AbortOnDropHandle<()>,
    bin: tempfile::TempDir,
    _fixture: Fixture,
}

fn code_mode_reply(code: &str) -> FixtureReply {
    let response = json!({
        "id": "installed-code-mode", "object": "chat.completion.chunk", "created": 1,
        "model": "test", "choices": [{
            "index": 0, "finish_reason": "tool_calls", "delta": {
                "role": "assistant", "tool_calls": [{
                    "index": 0, "id": "installed-worker", "type": "function", "function": {
                        "name": "code_mode", "arguments": json!({"code": code}).to_string()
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
    async fn start(code: &'static str, mcp: McpFixture, missing_worker: bool) -> Self {
        let installed_worker =
            installed_binary("rustx-server", CODE_MODE_WORKER).expect("extracted release archives");
        let provider = FixtureServer::start(move |attempt, _| {
            if attempt == 0 {
                code_mode_reply(code)
            } else {
                sse_fixture("openai_chat", "plain_text.sse")
            }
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
        std::fs::write(
            &catalog,
            format!(
                "approval_mode = \"full_access\"\n{defaults}\n[agent.tools.sources]\nfixture = {{exposure = \"code_mode\", selection = \"all\"}}\n"
            ),
        )
        .unwrap();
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
        let execution = Command::from(staged_client_command(&bootstrap))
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
            _mcp_server: mcp_server,
            bin,
            _fixture: fixture,
        }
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
            let mcp = McpFixture {
                echo_call_count_file: Some(calls.path().to_owned()),
                ..McpFixture::default()
            };
            let run = InstalledRun::start(ECHO_CODE, mcp, missing_worker).await;
            start_turn(&run.client, &run.target, "exercise installed Code Mode").await;
            let state = settled(&run.client, &run.target).await;
            assert!(
                state["messages"].to_string().contains("Hello world"),
                "{state}"
            );

            let requests = run.provider.request_bodies();
            assert_eq!(requests.len(), 2, "{requests:?}");
            let response: serde_json::Value = serde_json::from_str(&requests[1]).unwrap();
            let tool = response["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| {
                    message["role"] == "tool" && message["tool_call_id"] == "installed-worker"
                })
                .expect("provider-visible Code Mode result");
            let content = tool["content"].to_string();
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
                assert!(content.contains("FIXTURE ECHO / 2a"), "{content}");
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
        let code = "return await tools.call({source: 'fixture', tool: 'slow'}, {});";
        let run = InstalledRun::start(code, mcp, false).await;
        let turn_id = start_turn(&run.client, &run.target, "interrupt installed Code Mode").await;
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
        run.shutdown().await;
    })
    .await;
}

#[cfg(target_os = "linux")]
fn descendants(server: u32) -> Vec<(i32, std::path::PathBuf)> {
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
