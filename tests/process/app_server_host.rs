//! Host callback uncertainty across actual App Server SIGKILL and native reopen.
#![cfg(unix)]
use super::{
    app_server::{
        assert_only_client_binding, bounded, bundled_program, isolated_server_pair, server_program,
        stage_client_capture_storage, terminate,
    },
    app_server_readiness::websocket_startup,
};
use crate::common::provider_emulator::ProviderEmulator;
use rustx::app_server::protocol::*;
use rustx::local_runtime::session::SessionPersistentState;
use rustx::local_runtime::session_controller::SessionController;
use rustx::tools::host::HostToolDefinition;
use rustx_session::Session;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::ToolExecutionStatus;
use std::{path::Path, process::Stdio};
use tokio::process::{Child, Command};
#[path = "../support/host_result.rs"]
mod host_result;
#[path = "../support/app_server_peer.rs"]
pub(super) mod peer;
use peer::Peer;

#[cfg(target_os = "linux")]
mod generation;

fn server_command(root: &Path, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env("HOST_TEST_KEY", "fixture")
        .args(["app-server", "--config"])
        .arg(root.join("rustx.toml"))
        .arg("--runtime-root")
        .arg(root.join("runtime"))
        .args(["--listen", "ws://127.0.0.1:0", "--token-file"])
        .arg(root.join("token"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn start(root: &Path) -> (Child, String, tokio::task::JoinHandle<()>) {
    let mut command = server_command(root, bundled_program());
    command
        .arg("--local-session-root")
        .arg(root.join("workspace"));
    launch(command).await
}

async fn launch(mut command: Command) -> (Child, String, tokio::task::JoinHandle<()>) {
    use tokio::io::AsyncBufReadExt as _;

    let mut child = command.spawn().unwrap();
    let (endpoint, stderr) = websocket_startup(&mut child).await;
    let diagnostics = tokio::spawn(async move {
        let mut lines = stderr.lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            eprintln!("{line}");
        }
    });
    (child, endpoint, diagnostics)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_effect_is_unknown_after_process_death_and_is_never_automatically_replayed() {
    tokio::time::timeout(std::time::Duration::from_secs(180),async {
        let Some(provider)=ProviderEmulator::start("app_server_host_crash").await else {return;};
        let root=tempfile::tempdir().unwrap();let workspace=root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();std::fs::create_dir(root.path().join("home")).unwrap();
        std::fs::write(root.path().join("token"),"trusted-host-test").unwrap();
        std::fs::write(root.path().join("rustx.toml"),toml::to_string_pretty(&serde_json::json!({
            // Host crash recovery is not a permission-mode test; Full Access
            // admits Host tools without Ask so the fixture reaches the
            // SIGKILL / OutcomeUnknown boundary.
            "approval_mode":"full_access",
            "agent":{"model":{"model":"emulator/chat-model"}},
            "providers":{"emulator":{"protocol":"openai_chat_completions","base_url":provider.openai_base_url(),"api_key":"$HOST_TEST_KEY"}},
            "models":{"emulator/chat-model":{"provider":"emulator","id":"chat-model","context_window":128_000,"max_output_tokens":1024,"capabilities":{"input_modalities":["text"],"output_modalities":["text"]},"compat":{"chat_reasoning_replay":"omit"}}}
        })).unwrap()).unwrap();
        let (mut process,endpoint,diagnostics)=start(root.path()).await;
        let mut client=Peer::connect(&endpoint).await;
        let definition=HostToolDefinition {
            output_schema: None,namespace:Some("business".into()),name:"lookup".into(),description:"Read application record".into(),permissions: None,
            input_schema:serde_json::json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false})};
        let MethodResult::SessionTransition {thread,session,..}=client.rpc(Method::SessionCreate {input_references: None,settings:SessionPersistentState {session_config: None,session_resources: None,cwd:workspace,model:None},dynamic_tools:vec![definition.clone()].into()}).await else {panic!("Thread")};
        client.rpc(Method::SessionName {session_id:session.id.clone(),name:"Host crash recovery".into()}).await;
        let target=client.follow(thread.id.clone()).await;
        client.rpc(Method::TurnStart {target: target.input_target(),input_id:"crash-input".into(),content:vec![UserInputBlock::Text(TextBlock {text:"crash-host".into()})]}).await;
        let ServerMessage::Request(request)=client.callback().await else {panic!("Host callback")};
        assert!(matches!(request.call,ServerRequestMethod::ToolCall(_)));
        let effects=root.path().join("external-effects");
        let mut file=std::fs::File::create(&effects).unwrap();
        std::io::Write::write_all(&mut file,b"effect committed once\n").unwrap();file.sync_all().unwrap();drop(file);
        process.kill().await.unwrap();
        let status=process.wait().await.unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status),Some(9));
        diagnostics.await.unwrap();drop(client);
        let (mut reopened,endpoint,diagnostics)=start(root.path()).await;
        let mut client=Peer::connect(&endpoint).await;
        let MethodResult::Thread {thread:stored}=client.rpc(Method::ThreadRead {thread_id:thread.id.clone()}).await else {panic!("persisted Thread")};
        assert_eq!(stored.dynamic_tools,thread.dynamic_tools);assert_eq!(stored.node_id,thread.node_id);
        let MethodResult::ThreadToolsPage {definitions,..}=client.rpc(Method::ThreadToolsRead {thread_id:thread.id.clone(),catalog:stored.dynamic_tools,offset:0}).await else {panic!("persisted declarations")};
        assert_eq!(definitions,vec![definition]);
        let target=client.follow(thread.id.clone()).await;
        loop {
            let MethodResult::Checkpoint {checkpoint}=client.rpc(Method::SessionCheckpoint {target:target.clone(),trace_records:Vec::new()}).await else {panic!("recovery checkpoint")};
            if checkpoint.snapshot.attempt.as_ref().is_none_or(|attempt|matches!(attempt.phase,rustx::session_view::ViewAttemptPhase::Settled {..})) {
                break;
            }
            tokio::task::yield_now().await;
        }
        drop(client);
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(i32::try_from(reopened.id().unwrap()).unwrap()),nix::sys::signal::Signal::SIGTERM).unwrap();
        assert!(reopened.wait().await.unwrap().success());diagnostics.await.unwrap();
        let sessions=SessionController::open(&root.path().join("runtime")).unwrap();
        let access=sessions.acquire_session(&session.id,Some(&thread.node_id)).await.unwrap();
        let store=Session::open_existing(thread.id.clone(),&access.database_path).unwrap();
        let canonical=store.load_canonical().unwrap();
        let results:Vec<_>=canonical.iter().filter_map(|message|if let MessageBlock::Tool(tool)=message {Some(&tool.result)}else {None}).collect();
        assert_eq!(results.len(),1);assert!(matches!(results[0].status,ToolExecutionStatus::OutcomeUnknown {..}));
        assert_eq!(std::fs::read_to_string(effects).unwrap(),"effect committed once\n");
        let requests = provider.requests().await;
        assert_eq!(requests.len(), 2, "one original request and one distinct continuation");
        let messages = requests[1]["body"]["messages"].as_array().unwrap();
        let replies = messages.iter().filter(|message| message["role"] == "tool").collect::<Vec<_>>();
        let [reply] = replies.as_slice() else {panic!("one unknown tool outcome")};
        assert_eq!(reply["tool_call_id"], "uncertain-host-call");
        assert!(reply["content"].as_str().unwrap().contains("without a recoverable result"));
        let events = store.read_events(None,128).unwrap().events;
        assert!(events.len() < 128);
        assert_eq!(events.iter().filter(|entry| matches!(&entry.event, rustx_events::types::RuntimeEvent::NativeToolInvocation {
            tool_id, fact: rustx_transcript::tools::invocation::NativeInvocationFact::Started, ..
        } if tool_id.as_str().starts_with("tool-host_"))).count(), 1, "recovery cannot repeat the Host effect");
        drop(store);drop(access);drop(sessions);
provider.finish().await;
    }).await.expect("actual process recovery completes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_server_validates_large_host_stream_without_client_storage() {
    host_stream_without_client_storage(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_server_arbitrates_two_streaming_host_candidates_without_client_storage() {
    host_stream_without_client_storage(true).await;
}

async fn host_stream_without_client_storage(concurrent_candidate: bool) {
    bounded(async {
        use base64::Engine as _;
        use {rustx::app_server::host_upload::{HostUploadRefusal, MAX_CHUNK_BYTES, canonical_digest}, rustx::app_server::transport::MAX_MESSAGE_BYTES, rustx_transcript::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES, rustx_transcript::tools::types::ManagedOutputContinuation};
        use serde_json::{Value, json};
        use sha2::{Digest as _, Sha256};

        async fn send(host: &mut peer::Peer, counts: &mut (usize, usize), method: &str, params: Value) -> Response {
            let frame = json!({"jsonrpc": "2.0", "method": format!("item/tool/result/{method}"), "params": params});
            let frame_bytes = host.next_request_bytes(frame.clone());
            assert!(frame_bytes < MAX_MESSAGE_BYTES);
            counts.0 += 1;
            counts.1 += frame_bytes;
            host.raw_request(frame).await
        }

        let Some(provider) = ProviderEmulator::start("app_server_host_broadcast").await else { return; };
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        std::fs::create_dir(root.path().join("home")).unwrap();
        std::fs::write(root.path().join("token"), "trusted-host-test").unwrap();
        std::fs::write(root.path().join("rustx.toml"), toml::to_string_pretty(&json!({
            "approval_mode": "full_access",
            "agent":{"model":{"model":"emulator/chat-model"}},
            "providers":{"emulator":{"protocol":"openai_chat_completions","base_url":provider.openai_base_url(),"api_key":"$HOST_TEST_KEY"}},
            "models":{"emulator/chat-model":{"provider":"emulator","id":"chat-model","context_window":128_000,"max_output_tokens":1024,"capabilities":{"input_modalities":["text"],"output_modalities":["text"]},"compat":{"chat_reasoning_replay":"omit"}}}
        })).unwrap()).unwrap();
        let (bin, server) = isolated_server_pair();
        stage_client_capture_storage(bin.path(), false);
        let mut command = server_command(root.path(), server);
        command.env_clear().env("HOME", root.path().join("home")).env("PATH", bin.path())
            .env("TMPDIR", &scratch).env("HOST_TEST_KEY", "fixture")
            .arg("--local-session-root").arg(&workspace);
        let (mut child, endpoint, diagnostics) = launch(command).await;
        let mut host = Peer::connect(&endpoint).await;
        let definitions = ["business", "inventory"].map(|namespace| HostToolDefinition {
            output_schema: None,
            namespace: Some(namespace.into()), name: "lookup".into(), description: "Look up a record".into(),
            permissions: None, input_schema: json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false}),
        });
        let MethodResult::SessionTransition { session, thread, .. } = host.rpc(Method::SessionCreate {
            input_references: None,
            dynamic_tools: definitions.to_vec().into(), settings: SessionPersistentState { session_config: None, session_resources: None, cwd: workspace.clone(), model: None },
        }).await else { panic!("Session creation") };
        host.rpc(Method::SessionName { session_id: session.id.clone(), name: "Installed Host stream".into() }).await;
        let target = host.follow(thread.id.clone()).await;
        let mut loser = if concurrent_candidate {
            let mut loser = Peer::connect(&endpoint).await;
            loser.follow(thread.id.clone()).await;
            Some(loser)
        } else { None };
        #[cfg(target_os = "linux")]
        let measurement = std::env::var("RUSTX_HOST_MEASUREMENT_MIB").ok().map(|value| {
            let mebibytes = value.parse::<usize>().expect("measurement size in MiB");
            assert!((2..=16).contains(&mebibytes));
            let process = std::path::PathBuf::from(format!("/proc/{}", child.id().unwrap()));
            let (cpu, writes) = super::app_server::process_cpu_and_write_counters(&process);
            (mebibytes, process, cpu, writes, std::time::Instant::now())
        });
        let MethodResult::TurnInputAccepted { turn_id, disposition: TurnInputDisposition::Started, .. } = host.rpc(Method::TurnStart {
            target: target.input_target(), input_id: uuid::Uuid::new_v4().to_string(),
            content: vec![UserInputBlock::Text(TextBlock { text: "shared host request".into() })],
        }).await else { panic!("turn admission") };
        tokio::select! {
            _ = provider.await_gate("host-call") => {}
            () = host.settled(&turn_id) => panic!("Attempt ended before the installed Host received a callback ({} provider requests)", provider.requests().await.len()),
        }
        provider.release_gate("host-call").await;
        let ServerMessage::Request(request) = host.callback().await else { panic!("Host callback") };
        let ServerRequestMethod::ToolCall(tool) = request.call else { panic!("Host tool call") };
        assert_eq!(tool.arguments, json!({"key":"invoice"}));
        let mut candidate = serde_json::to_value(tool.upload_scope.unwrap()).unwrap();
        candidate["requestId"] = json!(request.id);
        candidate["threadId"] = json!(thread.id);
        candidate["turnId"] = json!(turn_id);
        candidate["callId"] = json!(tool.call_id);
        candidate["uploadId"] = json!(uuid::Uuid::new_v4().to_string());

        #[cfg(target_os = "linux")]
        let padding = measurement.as_ref().map_or(600_000, |(mib, ..)| (mib * 1_048_576 - 64) / 2);
        #[cfg(not(target_os = "linux"))]
        let padding = 600_000;
        let body = format!("installed-head:{}installed-middle{}:installed-tail", "q".repeat(padding), "z".repeat(padding));
        assert!(body.len() > MAX_MESSAGE_BYTES);
        let items = json!([{"typeTag": 1, "length": body.len().to_string()}]);
        let accepted = |response: Response| assert!(matches!(&response, Response::Success(reply)
            if matches!(reply.result, MethodResult::HostUploadAccepted { duplicate: false })), "{response:?}");
        let mut counts = (0, 0);
        #[cfg(target_os = "linux")]
        let upload_started = std::time::Instant::now();
        accepted(send(&mut host, &mut counts, "begin", json!({"candidate":candidate,"count":1,"total":body.len().to_string(),"success":true})).await);
        accepted(send(&mut host, &mut counts, "descriptors", json!({"candidate":candidate,"offset":0,"items":items})).await);
        let mut losing_counts = (0, 0);
        let losing = if let Some(peer) = loser.as_mut() {
            let ServerMessage::Request(copy) = peer.callback().await else { panic!("second Host callback") };
            let ServerRequestMethod::ToolCall(call) = copy.call else { panic!("second Host tool call") };
            assert_eq!(call.arguments, tool.arguments);
            let mut losing = serde_json::to_value(call.upload_scope.unwrap()).unwrap();
            losing["requestId"] = json!(copy.id);
            losing["threadId"] = json!(thread.id);
            losing["turnId"] = json!(turn_id);
            losing["callId"] = json!(call.call_id);
            losing["uploadId"] = json!(uuid::Uuid::new_v4().to_string());
            accepted(send(peer, &mut losing_counts, "begin", json!({"candidate":losing,"count":1,"total":body.len().to_string(),"success":true})).await);
            accepted(send(peer, &mut losing_counts, "descriptors", json!({"candidate":losing,"offset":0,"items":items})).await);
            for (index, chunk) in body.as_bytes().chunks(MAX_CHUNK_BYTES).take(4).enumerate() {
                accepted(send(peer, &mut losing_counts, "chunk", json!({
                    "candidate":losing,"itemIndex":0,"sequence":(index + 1).to_string(),
                    "offset":(index * MAX_CHUNK_BYTES).to_string(),
                    "dataBase64":base64::engine::general_purpose::STANDARD.encode(chunk),
                    "sha256":format!("{:x}", Sha256::digest(chunk)),
                })).await);
            }
            Some(losing)
        } else { None };
        for (sequence, chunk) in body.as_bytes().chunks(MAX_CHUNK_BYTES).enumerate() {
            accepted(send(&mut host, &mut counts, "chunk", json!({
                "candidate":candidate,"itemIndex":0,"sequence":(sequence + 1).to_string(),
                "offset":(sequence * MAX_CHUNK_BYTES).to_string(),
                "dataBase64":base64::engine::general_purpose::STANDARD.encode(chunk),
                "sha256":format!("{:x}", Sha256::digest(chunk)),
            })).await);
        }
        let mut end = json!({"candidate":candidate,"count":1,"success":true,"total":body.len().to_string(),"digest":"0".repeat(64)});
        assert!(matches!(send(&mut host, &mut counts, "end", end.clone()).await, Response::Failure(error)
            if matches!(error.error.data, Some(ErrorData::HostUploadRejected { reason: HostUploadRefusal::DigestMismatch }))));
        let digest: sha2::digest::Output<Sha256> = canonical_digest(&[(1, body.as_bytes())]).into();
        end["digest"] = json!(format!("{digest:x}"));
        accepted(send(&mut host, &mut counts, "end", end).await);
        if let (Some(peer), Some(losing)) = (loser.as_mut(), losing) {
            assert!(matches!(send(peer, &mut losing_counts, "abort", json!({"candidate": losing})).await,
                Response::Failure(error) if matches!(error.error.data,
                Some(ErrorData::HostUploadRejected { reason: HostUploadRefusal::Late }))));
        }
        drop(loser);
        #[cfg(target_os = "linux")]
        let upload_ms = upload_started.elapsed().as_secs_f64() * 1000.0;
        host.settled(&turn_id).await;
        #[cfg(target_os = "linux")]
        if let Some((_, process, start_cpu, start_writes, started)) = measurement {
            let (cpu, writes) = super::app_server::process_cpu_and_write_counters(&process);
            let status = std::fs::read_to_string(process.join("status")).unwrap();
            let peak_kib = status.lines().find_map(|line| line.strip_prefix("VmHWM:"))
                .unwrap().split_ascii_whitespace().next().unwrap().parse::<u64>().unwrap();
            println!("HOST_MEASUREMENT {}", json!({
                "body_bytes": body.len(), "request_frames": counts.0, "host_to_server_json_bytes": counts.1,
                "server_peak_rss_kib": peak_kib, "server_write_bytes": writes - start_writes,
                "server_cpu_ticks": cpu - start_cpu, "settlement_ms": started.elapsed().as_secs_f64() * 1000.0,
                "upload_ms": upload_ms, "including_settlement_ms": upload_started.elapsed().as_secs_f64() * 1000.0,
                "concurrent_candidates": if concurrent_candidate { 2 } else { 1 },
                "losing_candidate_frames": losing_counts.0,
                "losing_candidate_json_bytes": losing_counts.1,
            }));
        }

        assert_only_client_binding(&scratch);
        let requests = provider.requests().await;
        assert_eq!(requests.len(), 2, "the model call and one bounded tool continuation");
        let tool_content: Vec<_> = requests[1]["body"]["messages"].as_array().unwrap().iter()
            .filter(|message| message["role"] == "tool").collect();
        assert_eq!(tool_content.len(), 1);
        let preview = tool_content[0]["content"].as_str().unwrap();
        assert!(preview.len() <= MAX_MODEL_TOOL_RESULT_BYTES);
        assert!(preview.contains("installed-head:") && preview.contains(":installed-tail"));
        assert!(!preview.contains("installed-middle"));
        host.rpc(Method::SessionDetach { target }).await;
        drop(host);
        terminate(&child);
        assert!(child.wait().await.unwrap().success());
        diagnostics.await.unwrap();
        let sessions = SessionController::open(&root.path().join("runtime")).unwrap();
        let access = sessions.acquire_session(&session.id, Some(&thread.node_id)).await.unwrap();
        let store = Session::open_existing(thread.id, &access.database_path).unwrap();
        let canonical = store.load_canonical().unwrap();
        let durable_events = store.read_events(None, 128).unwrap().events.len();
        assert!(durable_events <= 32, "streaming chunks must not generate durable events, got {durable_events}");
        if std::env::var_os("RUSTX_HOST_MEASUREMENT_MIB").is_some() {
            println!("HOST_JOURNAL_MEASUREMENT {}", json!({
                "body_bytes": body.len(),
                "durable_events": durable_events,
                "database_bytes": access.database_path.metadata().unwrap().len(),
            }));
        }
        let results: Vec<_> = canonical.iter().filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(&tool.result),
            _ => None,
        }).collect();
        let [result] = results.as_slice() else { panic!("exactly one canonical tool result") };
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let result = host_result::completed(&store, &canonical);
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(result.truncation.as_ref().unwrap().original_bytes, Some(body.len() as u64));
        assert!(matches!(result.managed_output.as_deref(), Some(ManagedOutputContinuation::Unavailable { .. })));
        assert_eq!(std::fs::read_dir(workspace).unwrap().count(), 0);
        provider.finish().await;
    }).await;
}
