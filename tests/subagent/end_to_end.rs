//! Durable native child Agent activations end to end through the real
//! `rustx` binary.
//!
//! The parent process is the real App Server (`rustx app-server --listen
//! stdio`), driven over the one external product protocol. The deterministic provider fixture
//! routes by request body: the parent's first turn answers with a `subagent`
//! tool call, the child runtime (a real second `rustx` process in
//! `--subagent-child` mode) asks the same fixture about its delegated task,
//! and the parent's continuation turns answer with plain text.
//!
//! # No sleep-based readiness
//!
//! Every wait is a protocol round trip: the driver reads bounded authoritative
//! checkpoints until the committed transcript shows the expected content. The
//! child's own liveness is bounded by its startup and delegation envelopes,
//! not by the test.

use std::sync::Arc;

use crate::parent::{Parent, ParentBindings};
use rustx::app_server::protocol::{ErrorData, Method, MethodResult};

/// The outer liveness guard of one process interaction.
const LIVENESS: std::time::Duration = std::time::Duration::from_mins(2);

/// A catalog pointing at a local fixture server.
fn models_json(base_url: &str) -> String {
    format!(
        r#"[providers.fixture]
protocol = "openai_chat_completions"
base_url = "{base_url}"
api_key = "$RUSTX_SUBAGENT_TEST_KEY"

[models."fixture/subagent-model"]
provider = "fixture"
id = "subagent-model"
context_window = 128000
max_output_tokens = 512
request_params = '{{"temperature":0.11}}'

[models."fixture/subagent-model".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."fixture/subagent-model".compat]
chat_reasoning_replay = "omit"
"#
    )
}

const SESSION_TOML: &str = r#"agent_id = "agent-parent"
approval_mode = "full_access"


[subagents]
max_concurrent = 4

[subagents.roles]
[subagents.roles.explore]
description = "Read-only repository exploration."

[subagents.roles.explore.tools]
builtin = {read = 'direct', find = 'direct', grep = 'direct'}


[agent]
agents = ["explore"]
tools.derived.agents = "direct"

[agent.model]
model = "fixture/subagent-model"
"#;

const SHARED_SUBDIRECTORY_SESSION_TOML: &str = r#"agent_id = "agent-parent"
approval_mode = "full_access"


[subagents]
max_concurrent = 4

[subagents.roles]
[subagents.roles.explore]
description = "Read the preserved logical project scope."

[subagents.roles.explore.tools]
builtin = {read = 'direct'}


[agent]
agents = ["explore"]

[agent.model]
model = "fixture/subagent-model"


[agent.tools]
derived = {agents = "direct"}
builtin = {read = 'direct'}

[agent.plugins.agent_status]
enabled = true
"#;

/// The `explore` agent's instruction document, written into the workspace so
/// the parent generation can freeze it. It deliberately says nothing about
/// the final handoff: that rule is runtime-owned subagent execution
/// semantics (Issue #192), composed by the runtime rather than repeated by
/// every user-authored role Markdown body.
const EXPLORE_INSTRUCTIONS: &str = "You are a read-only exploration subagent of the rustX \
runtime. Answer the delegated task by inspecting the shared workspace with the capabilities \
your definition authorized.";

/// Writes the parent's authored document and role resources, then launches
/// the real App Server parent over its Session (a new one unless `resume`
/// names it). The optional live-inspection bind fault reaches only the real
/// child process: the parent itself never binds a child endpoint.
async fn launch_parent(
    root: &std::path::Path,
    workspace: &std::path::Path,
    models: &str,
    session: &str,
    key: &str,
    resume: Option<&rustx::local_runtime::SessionId>,
    fail_live_inspection: bool,
) -> Parent {
    let mut environment = vec![("RUSTX_SUBAGENT_TEST_KEY", key)];
    if fail_live_inspection {
        environment.push(("RUSTX_TEST_LIVE_INSPECTION_BIND_FAILURE", "1"));
    }
    launch_parent_with_environment(root, workspace, models, session, &environment, resume).await
}

async fn launch_parent_with_environment(
    root: &std::path::Path,
    workspace: &std::path::Path,
    models: &str,
    session: &str,
    environment: &[(&str, &str)],
    resume: Option<&rustx::local_runtime::SessionId>,
) -> Parent {
    write_parent_fixture(root, workspace, models, session);
    Parent::spawn(&ParentBindings::under(root, workspace), environment, resume).await
}

fn write_parent_fixture(
    root: &std::path::Path,
    workspace: &std::path::Path,
    models: &str,
    session: &str,
) {
    std::fs::create_dir_all(workspace.join(".agents/agents/explore")).expect("workspace");
    std::fs::write(
        workspace.join(".agents/agents/explore.toml"),
        EXPLORE_INSTRUCTIONS,
    )
    .expect("explore instructions");
    let mut document: serde_json::Value = rustx::toml_authoring::parse(session.as_bytes()).unwrap();
    crate::launch_fixture::write_roles(workspace, &mut document["subagents"]);
    std::fs::write(
        root.join("rustx.toml"),
        format!("{}\n{models}", toml::to_string_pretty(&document).unwrap()),
    )
    .expect("rustx.toml");
}

/// Launches a new parent Session over `<root>/workspace`.
async fn spawn_parent(root: &std::path::Path, models: &str, session: &str, key: &str) -> Parent {
    launch_parent(
        root,
        &root.join("workspace"),
        models,
        session,
        key,
        None,
        false,
    )
    .await
}

/// Reopens the explicitly identified Session in a new parent process.
async fn reopen_parent(
    root: &std::path::Path,
    models: &str,
    session: &str,
    key: &str,
    session_id: &rustx::local_runtime::SessionId,
) -> Parent {
    launch_parent(
        root,
        &root.join("workspace"),
        models,
        session,
        key,
        Some(session_id),
        false,
    )
    .await
}

/// Routes one provider request by body content. The parent and the child
/// runtime share this fixture, so attempt order is NOT the routing key.
fn route(body: &str) -> crate::common::FixtureReply {
    if body.contains("CHILD-ANSWER") {
        // The parent's post-settlement turn: the child's answer arrived as a
        // new inbound from the child agent.
        crate::common::sse_fixture("openai_chat", "subagent_parent_final.sse")
    } else if body.contains("\\\"role\\\":\\\"tool\\\"") || body.contains("\"role\":\"tool\"") {
        // The parent's delegation-acknowledgment turn, right after the
        // `subagent` tool result committed.
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    } else if body.contains("count the workspace files") {
        // The child runtime's own model call: the delegated task is its user
        // message.
        crate::common::sse_fixture("openai_chat", "subagent_child_answer.sse")
    } else {
        // The parent's first turn.
        crate::common::sse_fixture("openai_chat", "subagent_tool_call.sse")
    }
}

/// Routes the Issue #462 shared-workspace real-child proof. The child can
/// reach the final answer only after its real `read` tool resolves an
/// uncommitted parent file against the frozen Session workspace binding
/// carried over IPC and composed into its `ConversationToolRuntime`.
fn shared_subdirectory_route(body: &str) -> crate::common::FixtureReply {
    let is_parent = body.contains("please delegate the shared scope");
    let has_tool_history =
        body.contains("\\\"role\\\":\\\"tool\\\"") || body.contains("\"role\":\"tool\"");
    if is_parent && !has_tool_history {
        crate::common::sse_fixture("openai_chat", "issue189_subagent_tool_call.sse")
    } else if is_parent {
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    } else if body.contains("ISSUE189_FROZEN_OVERLAY") {
        crate::common::sse_fixture("openai_chat", "issue189_child_scoped_answer.sse")
    } else if body.contains("read the local overlay from local/runtime.env") {
        crate::common::sse_fixture("openai_chat", "issue189_child_read_tool_call.sse")
    } else {
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    }
}

/// The hard-parent-death fixture gates the child's provider response. The
/// parent receives its delegation tool call normally; only the real child
/// request is held, which makes the child nonterminal while the parent is
/// killed abruptly.
fn hard_parent_death_route(
    body: &str,
    gate: &Arc<crate::common::HeaderGate>,
) -> crate::common::FixtureReply {
    let has_tool_history =
        body.contains("\\\"role\\\":\\\"tool\\\"") || body.contains("\"role\":\"tool\"");
    if body.contains("please delegate hard parent death gate") && !has_tool_history {
        crate::common::sse_fixture("openai_chat", "subagent_hard_death_tool_call.sse")
    } else if body.contains("hard parent death gate") && !has_tool_history {
        crate::common::sse_fixture("openai_chat", "subagent_child_answer.sse")
            .with_header_gate(Arc::clone(gate))
    } else {
        // If recovery admits its Runtime-authored interruption, the model
        // receives a harmless ordinary answer. It must never receive a new
        // delegation tool call.
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    }
}

#[cfg(unix)]
fn direct_subagent_pids(parent_pid: u32) -> Vec<u32> {
    let output = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,args="])
        .output()
        .expect("ps must be available for the process regression");
    assert!(output.status.success(), "ps must succeed");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<u32>().ok()?;
            let process_parent_pid = fields.next()?.parse::<u32>().ok()?;
            let args = fields.collect::<Vec<_>>().join(" ");
            (process_parent_pid == parent_pid && args.contains("--subagent-child")).then_some(pid)
        })
        .collect()
}

#[cfg(unix)]
fn process_state(pid: u32) -> Option<char> {
    let output = std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
        .expect("ps must be available for the process regression");
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .chars()
        .next()
}

#[cfg(unix)]
async fn wait_for_direct_subagent(parent_pid: u32) -> Vec<u32> {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let children = direct_subagent_pids(parent_pid);
            if !children.is_empty() {
                return children;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the real child process must become observable")
}

#[cfg(unix)]
async fn wait_for_no_running_processes(pids: &[u32]) {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let running = pids
                .iter()
                .filter_map(|pid| process_state(*pid))
                .any(|state| state != 'Z');
            if !running {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the old child process must exit after parent death");
}

fn has_runtime_interrupted_notice(message: &rustx::message::types::MessageBlock) -> bool {
    matches!(
        message,
        rustx::message::types::MessageBlock::User(user)
            if matches!(user.source, rustx::message::types::UserSource::Runtime)
                && user.content.iter().any(|block| match block {
                    rustx::message::types::UserContentBlock::Text(text) => {
                        text.text.contains("was interrupted")
                    }
                    _ => false,
                })
    )
}

/// Issue #462 (B01/B02/B05): the parent Session workspace is a repository
/// subdirectory. A real child process receives that exact frozen binding over
/// IPC, composes its tool runtime there (no worktree, no copy), and reads a
/// file the parent has never committed. The Runtime Client projection names
/// the same directory, the inactive Agent owns no workspace resource, and
/// wider repository guidance outside the binding stays undiscovered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn a_real_child_shares_the_session_workspace_subdirectory() {
    let server = crate::common::FixtureServer::start_with_body(|_attempt, _head, body| {
        shared_subdirectory_route(body)
    })
    .await;
    let root = tempfile::tempdir().expect("temp root");
    let repository = root.path().join("repository");
    let logical_parent = repository.join("backend");
    std::fs::create_dir_all(logical_parent.join(".agents/agents/explore"))
        .expect("logical workspace");
    std::fs::write(
        logical_parent.join(".agents/agents/explore.toml"),
        EXPLORE_INSTRUCTIONS,
    )
    .expect("instructions");
    std::fs::write(
        logical_parent.join("scope-marker.txt"),
        "ISSUE187_BACKEND_MARKER\n",
    )
    .expect("marker");
    // The repository contains wider resources outside the Session binding.
    // Neither parent nor child project guidance may discover them.
    std::fs::write(
        repository.join("AGENTS.md"),
        "CFG236_WIDER_INSTRUCTIONS_MUST_NOT_APPEAR",
    )
    .unwrap();
    let wider = repository.join(".agents");
    std::fs::create_dir_all(wider.join("agents")).unwrap();
    std::fs::create_dir_all(wider.join("skills/wider")).unwrap();
    std::fs::write(
        wider.join("agents/explore.toml"),
        "CFG236_INVALID_WIDER_ROLE",
    )
    .unwrap();
    std::fs::write(
        wider.join("skills/wider/SKILL.md"),
        "---\nname: wider\ndescription: CFG236_WIDER_SKILL_MUST_NOT_APPEAR\n---\nWider guidance",
    )
    .unwrap();
    let mut session: serde_json::Value =
        rustx::toml_authoring::parse(SHARED_SUBDIRECTORY_SESSION_TOML.as_bytes()).unwrap();
    crate::launch_fixture::write_roles(&logical_parent, &mut session["subagents"]);
    // Uncommitted parent state: the child sees it in place (B02).
    std::fs::create_dir_all(logical_parent.join("local")).expect("overlay parent");
    std::fs::write(
        logical_parent.join("local/runtime.env"),
        "ISSUE189_FROZEN_OVERLAY\n",
    )
    .expect("uncommitted parent state");

    let models = models_json(&server.url("/v1"));
    std::fs::write(
        root.path().join("rustx.toml"),
        format!("{}\n{models}", toml::to_string_pretty(&session).unwrap()),
    )
    .unwrap();
    let mut bindings = ParentBindings::under(root.path(), &logical_parent);
    bindings.execution = true;
    let mut process = Parent::spawn(
        &bindings,
        &[("RUSTX_SUBAGENT_TEST_KEY", "subagent-secret")],
        None,
    )
    .await;
    process.attach().await;
    process.start_turn("please delegate the shared scope").await;

    let mut final_snapshot = None;
    for _ in 0..4_000 {
        let snapshot = process.snapshot().await;
        let answered = snapshot.messages.iter().any(|message| match message {
            rustx::message::types::MessageBlock::User(user) => user.content.iter().any(|block| {
                matches!(
                    block,
                    rustx::message::types::UserContentBlock::Text(text)
                        if text.text.contains("CHILD-SCOPE-OVERLAY-OK")
                )
            }),
            _ => false,
        });
        if snapshot.agents.iter().any(|subagent| {
            subagent.activation_state == rustx::runtime::subagent::SubagentState::Succeeded
        }) && answered
        {
            final_snapshot = Some(snapshot);
            break;
        }
        tokio::task::yield_now().await;
    }
    let snapshot = final_snapshot.expect("the scoped real child must succeed");
    let subagent = snapshot
        .agents
        .iter()
        .find(|subagent| {
            subagent.activation_state == rustx::runtime::subagent::SubagentState::Succeeded
        })
        .expect("the scoped real child must succeed");

    // Protocol v15 is one contract, not two coexisting ones. The same real
    // stdio/JSONL attachment that just carried the Issue #187 workspace
    // authority projection also carries the Issue #194 Agent Status window:
    // `statuses` is a list, and every composition in it publishes the
    // placement fact it was established with. A regression that renumbered
    // the protocol while dropping either half would fail here, at the real
    // transport rather than on a locally constructed DTO.
    let status = snapshot
        .statuses
        .last()
        .expect("the parent turn composed an Agent Status");
    assert!(
        status
            .opportunities
            .fresh_inbound
            .as_ref()
            .is_some_and(|fresh| fresh
                .target_message_id
                .as_ref()
                .is_some_and(|id| !id.as_str().is_empty()))
            || status
                .opportunities
                .post_tool_batch
                .as_ref()
                .is_some_and(|batch| batch.transcript_anchor.is_some()),
        "a composed status publishes the durable identity that places it: \
         {:?}",
        status.opportunities
    );
    assert!(
        status
            .status_message_id
            .as_ref()
            .is_some_and(|id| !id.as_str().is_empty()),
        "the composition identity travels with it"
    );
    // The retention bound is projection policy and is deliberately absent
    // from the published API a client compiles against: this target sees the
    // wire contract only, and it cannot name a window size.
    assert_eq!(
        subagent
            .workspace
            .canonicalize()
            .expect("canonical binding"),
        logical_parent
            .canonicalize()
            .expect("canonical Session workspace"),
        "the child runs in the parent's frozen Session workspace binding"
    );
    assert_eq!(
        subagent.state,
        rustx::runtime::subagent::AgentState::Inactive
    );
    assert!(subagent.current_activation.is_none());
    assert_eq!(
        std::fs::read_to_string(logical_parent.join("local/runtime.env"))
            .expect("shared state survives settlement"),
        "ISSUE189_FROZEN_OVERLAY\n"
    );
    assert!(
        !root.path().join("workspaces").exists(),
        "no Agent worktree or private workspace copy is ever allocated"
    );
    assert!(server.request_bodies().iter().any(|body| {
        body.contains("ISSUE189_FROZEN_OVERLAY")
            && body.contains("read the local overlay from local/runtime.env")
            && !body.contains("please delegate the shared scope")
    }));
    assert!(
        server
            .request_bodies()
            .iter()
            .all(|body| !body.contains("CFG236_")),
        "wider repository role, Skill, and project guidance stay undiscovered"
    );

    let (status, stderr) = process.shutdown().await;
    assert!(status.success(), "clean shutdown: {stderr}");
}

/// Read the advertised original message descriptors at the retained detail cut.
async fn original_child_request_messages(
    parent: &mut Parent,
    agent: &rustx::runtime::identity::AgentId,
    detail: &rustx::runtime_client::checkpoint::CheckpointPage,
    request: &str,
) -> Vec<serde_json::Value> {
    let sequence = request
        .strip_prefix("trace:")
        .expect("native Trace identity");
    let domain = format!("trace.records.{sequence}.detail.request.messages");
    let frontier = detail
        .collections
        .iter()
        .find(|frontier| frontier.domain == domain)
        .expect("advertised original request message collection");
    let mut messages = Vec::new();
    let mut offset = 0;
    loop {
        let result = parent
            .call(Method::ConversationCheckpointPage {
                target: parent.target(),
                agent_id: Some(agent.clone()),
                cut: detail.read_cut.clone(),
                domain: frontier.domain.clone(),
                offset,
                limit: 32,
            })
            .await;
        let Ok(MethodResult::CheckpointPage { page }) = result else {
            panic!("original child request message page: {result:?}");
        };
        assert_eq!(page.read_cut, detail.read_cut);
        assert_eq!(page.domain, frontier.domain);
        assert_eq!(page.total, frontier.total);
        assert!(page.items.len() <= 32);
        assert!(
            serde_json::to_vec(&page).unwrap().len()
                <= rustx::observation::bounded::CHECKPOINT_TARGET_BYTES
        );
        let end = offset + u64::try_from(page.items.len()).unwrap();
        for item in &page.items {
            assert_eq!(item.offset, u64::try_from(messages.len()).unwrap());
            assert_eq!(item.identity, format!("messages.{}", item.offset));
            messages.push(
                item.value
                    .clone()
                    .expect("finite original message descriptor"),
            );
        }
        if let Some(next) = page.next_offset {
            assert_eq!(next, end);
            assert!(next > offset && next < page.total);
            offset = next;
        } else {
            assert_eq!(end, page.total);
            break;
        }
    }
    assert_eq!(u64::try_from(messages.len()).unwrap(), frontier.total);
    messages
}

/// The complete subagent lifecycle through the real binary: the parent's
/// model delegates, the `subagent` intrinsic durably commits the child, a
/// real second `rustx` process boots headlessly, asks the provider about its
/// task, and its answer arrives in the parent's conversation as a new
/// message authored by the child agent. The parent's next turn consumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn a_subagent_child_runs_end_to_end_through_the_real_process_stack() {
    Box::pin(subagent_process_stack(false, false)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alias_product_root_child_startup_and_historical_inspection_share_authority() {
    Box::pin(subagent_process_stack(true, false)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delegated_model_change_resolves_its_own_profile_in_the_real_child() {
    Box::pin(subagent_process_stack(false, true)).await;
}

#[allow(clippy::too_many_lines)]
async fn subagent_process_stack(alias_root: bool, explicit_model: bool) {
    let server =
        crate::common::FixtureServer::start_with_body(|_attempt, _head, body| route(body)).await;
    let root = tempfile::tempdir().expect("temp root");
    if alias_root {
        std::fs::create_dir(root.path().join("canonical-product")).unwrap();
        std::os::unix::fs::symlink(
            root.path().join("canonical-product"),
            root.path().join("private"),
        )
        .unwrap();
    }
    let mut models = models_json(&server.url("/v1")).replace(
        r#"request_params = '{"temperature":0.11}'"#,
        r#"default_profile = "high""#,
    );
    models.push_str(
        r#"
[models."fixture/subagent-model".profiles.high]
request_params = '{"reasoning_effort":"high"}'

[models."fixture/delegated-model"]
provider = "fixture"
id = "delegated-model"
context_window = 128000
max_output_tokens = 512
default_profile = "native"
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
compat = { chat_reasoning_replay = "omit" }

[models."fixture/delegated-model".profiles.high]
max_output_tokens = 64

[models."fixture/delegated-model".profiles.native]
request_params = '{"reasoning_effort":"medium","temperature":0.6}'
max_output_tokens = 200
"#,
    );
    let mut session = SESSION_TOML.replace(
        "model = \"fixture/subagent-model\"",
        r#"model = "fixture/subagent-model"
profile = "high"
request_params = '{"temperature":0.37,"seed":17}'
max_output_tokens = { mode = "limit", tokens = 333 }"#,
    );
    if explicit_model {
        session
            .push_str("\n[subagents.roles.explore.model]\nmodel = \"fixture/delegated-model\"\n");
    }
    let mut process = spawn_parent(root.path(), &models, &session, "subagent-secret").await;

    // start -> initialize -> attach the parent Session
    let snapshot = process.attach().await;
    assert!(snapshot.agents.is_empty(), "no children at start");

    // The composed tool surface includes the subagent intrinsic.
    let tools = process.capability_tools().await;
    assert!(
        tools.iter().any(|tool| tool.name.as_str() == "subagent"),
        "the subagent intrinsic is composed: {:?}",
        tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>()
    );

    // submit the delegating turn
    process.start_turn("please delegate").await;

    // Poll the authoritative snapshot until the whole chain is visible:
    // the tool call committed, the child settled, its answer arrived as an
    // Agent-authored message, and the parent consumed it.
    let mut final_snapshot = None;
    let mut last_snapshot = None;
    let mut predicates = (false, false, false);
    for _ in 0..4_000 {
        let snapshot = process.snapshot().await;
        let child_answer = snapshot.messages.iter().any(|message| match message {
            rustx::message::types::MessageBlock::User(user) => {
                matches!(user.source, rustx::message::types::UserSource::Agent { .. })
                    && user.content.iter().any(|block| match block {
                        rustx::message::types::UserContentBlock::Text(text) => {
                            text.text.contains("CHILD-ANSWER")
                        }
                        _ => false,
                    })
            }
            _ => false,
        });
        let parent_consumed = snapshot.messages.iter().any(|message| match message {
            rustx::message::types::MessageBlock::Assistant(assistant) => {
                assistant.content.iter().any(|block| match block {
                    rustx::message::types::AssistantContentBlock::Text(text) => {
                        text.text.contains("The child counted three files.")
                    }
                    _ => false,
                })
            }
            _ => false,
        });
        let settled = snapshot.agents.iter().any(|subagent| {
            subagent.activation_state == rustx::runtime::subagent::SubagentState::Succeeded
        });
        predicates = (child_answer, parent_consumed, settled);
        if child_answer && parent_consumed && settled {
            final_snapshot = Some(snapshot);
            break;
        }
        last_snapshot = Some(snapshot);
        tokio::task::yield_now().await;
    }
    let Some(snapshot) = final_snapshot else {
        let bodies = (0..server.attempt_count())
            .map(|index| server.request_body(usize::try_from(index).expect("index fits usize")))
            .collect::<Vec<_>>();
        let (status, stderr) = process.shutdown().await;
        panic!(
            "the delegation chain must settle (exit: {status:?})\n\
             predicates (child_answer, parent_consumed, succeeded): {predicates:?}\n\
             last authoritative snapshot: {last_snapshot:#?}\nstderr:\n{stderr}\n\
             requests: {}\n{}",
            bodies.len(),
            bodies.join("\n---\n")
        );
    };

    // Issue #192: the child's model request carries the definition's
    // user-authored instructions composed with the runtime-owned
    // final-report rule — the user-authored document itself never states
    // the handoff rule.
    let bodies = server.request_bodies();
    // The parent's continuation requests also carry the delegated task inside
    // the tool-call history, and arrival order against the child's own model
    // request is nondeterministic (the tool result commits at delegation,
    // before the child runtime calls the provider). Select the child request
    // by content — it is the one WITHOUT the parent's original user message —
    // the same predicate the isolated-subdirectory regression uses below.
    let child_request = bodies
        .iter()
        .find(|body| {
            body.contains("count the workspace files") && !body.contains("please delegate")
        })
        .expect("the child's own model request was observed");
    let parent_requests = bodies
        .iter()
        .filter(|body| body.contains("please delegate"));
    assert_eq!(bodies.len(), 4);
    assert_eq!(parent_requests.clone().count(), 3);
    let budget = |request: &serde_json::Value| {
        request["max_tokens"]
            .as_u64()
            .or_else(|| request["max_completion_tokens"].as_u64())
    };
    for body in parent_requests {
        let request: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["model"], "subagent-model");
        assert_eq!(request["reasoning_effort"], "high");
        assert_eq!(request["temperature"], 0.37);
        assert_eq!(request["seed"], 17);
        assert_eq!(budget(&request), Some(333));
    }
    let child: serde_json::Value = serde_json::from_str(child_request).unwrap();
    if explicit_model {
        assert_eq!(child["model"], "delegated-model");
        assert_eq!(child["reasoning_effort"], "medium");
        assert_eq!(child["temperature"], 0.6);
        assert!(child.get("seed").is_none());
        assert_eq!(budget(&child), Some(200));
    } else {
        assert_eq!(child["model"], "subagent-model");
        assert_eq!(child["reasoning_effort"], "high");
        assert_eq!(child["temperature"], 0.37);
        assert_eq!(child["seed"], 17);
        assert_eq!(budget(&child), Some(333));
    }
    assert!(
        child_request.contains(EXPLORE_INSTRUCTIONS),
        "the child request carries the frozen user-authored instructions"
    );
    assert!(
        child_request.contains("Your final response is the complete handoff to the parent agent."),
        "the runtime-owned final-report rule reaches the child model without any \
         user-authored repetition"
    );

    // The registry surface is the authoritative lifecycle: one child,
    // succeeded, with no result content on the live projection (Issue
    // #178: `detail` is diagnostics-only; the answer arrived exactly once
    // through the canonical Agent-authored inbound proven above).
    assert_eq!(snapshot.agents.len(), 1, "exactly one child was owned");
    let subagent = &snapshot.agents[0];
    assert_eq!(
        subagent.activation_state,
        rustx::runtime::subagent::SubagentState::Succeeded
    );
    assert_eq!(subagent.agent, "explore");
    assert!(
        subagent.definition_digest.starts_with("sha256:"),
        "the committed child carries the definition digest it started with: {}",
        subagent.definition_digest
    );
    assert_eq!(
        subagent.detail, None,
        "the successful answer never rides the snapshot detail"
    );
    let subagent_wire = serde_json::to_string(subagent).expect("subagent view serializes");
    assert!(
        !subagent_wire.contains("CHILD-ANSWER"),
        "the successful answer appears nowhere in the serialized client view: {subagent_wire}"
    );

    // The dedicated status surface answers with the same snapshot.
    let response = process
        .call(Method::AgentStatus {
            target: process.target(),
            agent_id: subagent.agent_id.clone(),
        })
        .await;
    let Ok(MethodResult::DomainPage { page }) = response else {
        panic!("agent/status must succeed: {response:?}");
    };
    let status: rustx::runtime_client::RuntimeClientAgent =
        rustx::observation::bounded::decode_domain_value(
            page.items[0]
                .value
                .clone()
                .expect("small inline agent fixture"),
        )
        .expect("typed native agent");
    assert_eq!(
        status.activation_state,
        rustx::runtime::subagent::SubagentState::Succeeded
    );
    assert_eq!(status.activation_id, subagent.activation_id);
    assert_eq!(status.agent_id, subagent.agent_id);

    // The model receives the task name. The native status above retains both IDs.
    let tool_message = snapshot
        .messages
        .iter()
        .find_map(|message| match message {
            rustx::message::types::MessageBlock::Tool(tool) => Some(tool.clone()),
            _ => None,
        })
        .expect("the subagent tool result is committed");
    let tool_result = serde_json::to_value(&tool_message.result).unwrap();
    assert_eq!(tool_result["content"][0]["value"]["agent_id"], "explore_1");
    let text = tool_result.to_string();
    assert!(!text.contains(subagent.activation_id.as_str()));
    assert!(!text.contains(subagent.agent_id.as_str()));

    // The child really called the provider: its request carried the task and
    // the child's own requests never saw the parent's tool definitions. The
    // parent's continuation requests also carry the task inside the tool-call
    // history, so the child request is the one WITHOUT the parent's original
    // user message.
    let bodies = (0..server.attempt_count())
        .map(|index| server.request_body(usize::try_from(index).expect("index fits usize")))
        .collect::<Vec<_>>();
    let child_request = bodies
        .iter()
        .find(|body| {
            body.contains("count the workspace files") && !body.contains("please delegate")
        })
        .expect("the child runtime called the provider");
    assert!(
        !child_request.contains("\"name\":\"subagent\""),
        "the child has no subagent tool (no recursion): {child_request}"
    );
    assert!(
        child_request.contains("You are a read-only exploration subagent of the rustX runtime"),
        "the child persona is request-time AgentProfile System authority: {child_request}"
    );

    let child_conversation_id = subagent.child_conversation_id.clone();
    let agent_id = subagent.agent_id.clone();

    // The owner's explicit shutdown and a clean exit.
    let session_id = process.session_id.clone();
    let (status, stderr) = process.shutdown().await;
    assert!(
        status.success(),
        "the process must exit cleanly: {status} stderr={stderr}"
    );
    let attempts_before_reopen = server.attempt_count();

    // The parent and child runtime processes are both gone now. A new parent
    // process reopens the Session and reads the child's history through the
    // one external protocol (`agent/transcript`). This proves that the child
    // conversation, rather than the parent observation surface or a live
    // process, is the durable transcript authority, over the product surface.
    let mut reopened = reopen_parent(
        root.path(),
        &models,
        SESSION_TOML,
        "subagent-secret",
        &session_id,
    )
    .await;
    let reopened_snapshot = reopened.attach().await;
    assert_eq!(
        reopened_snapshot
            .agents
            .iter()
            .map(|agent| &agent.child_conversation_id)
            .collect::<Vec<_>>(),
        vec![&child_conversation_id]
    );
    let transcript = reopened
        .call(Method::AgentTranscript {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            at: rustx::durable::reading::ConversationWindowAt::Latest,
            limit: 32,
        })
        .await;
    let Ok(MethodResult::TranscriptWindow { window }) = transcript else {
        panic!("durable child history must be readable: {transcript:?}");
    };
    let root_locator = reopened_snapshot
        .messages
        .iter()
        .find_map(|message| {
            let rustx::message::types::MessageBlock::Assistant(assistant) = message else {
                return None;
            };
            assistant
                .content
                .iter()
                .enumerate()
                .find_map(|(index, block)| {
                    let rustx::message::types::AssistantContentBlock::ToolCall(call) = block else {
                        return None;
                    };
                    Some(rustx::runtime_client::trace::TraceToolLocator {
                        occurrence: rustx::observation::tool::RuntimeClientToolOccurrence {
                            locator:
                                rustx::observation::content::CanonicalContentLocator::ByMessageId {
                                    message_id: assistant.id.clone(),
                                },
                            block_index: rustx::message::types::ContentBlockIndex::new(
                                u32::try_from(index).unwrap(),
                            ),
                        },
                        call_id: Some(call.id.clone()),
                        tool_id: Some(call.tool_id.clone()),
                    })
                })
        })
        .expect("delegation has a canonical Tool occurrence");
    let located = reopened
        .call(Method::TraceLocateTool {
            target: reopened.target(),
            locator: root_locator.clone(),
        })
        .await;
    let Ok(MethodResult::TraceToolLocation {
        location: Some(located),
    }) = located
    else {
        panic!("reopened root tool navigation: {located:?}");
    };
    let selected = located
        .page
        .records
        .iter()
        .find(|record| record.id == located.record_id)
        .unwrap();
    assert_eq!(
        selected.tool.as_ref().unwrap().call_id.as_ref(),
        Some(
            root_locator
                .call_id
                .as_ref()
                .expect("finite fixture call identity")
        )
    );
    let page = serde_json::to_string(&window.page).unwrap();
    let trace = reopened
        .call(Method::AgentTrace {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            before: None,
            limit: 32,
            records: Vec::new(),
        })
        .await;
    let Ok(MethodResult::Trace { page: trace, .. }) = trace else {
        panic!("child Trace after exit: {trace:?}");
    };
    assert!(
        trace
            .records
            .iter()
            .any(|record| record.kind == rustx::observation::trace::TraceKind::Request)
    );
    let request = trace
        .records
        .iter()
        .find(|record| record.request.is_some())
        .unwrap();
    assert_eq!(
        request.state,
        rustx::observation::trace::TraceState::Completed
    );
    let cut = trace.read_cut.as_ref().expect("retained child Trace cut");
    let headers = reopened
        .call(Method::ConversationCheckpointPage {
            target: reopened.target(),
            agent_id: Some(agent_id.clone()),
            cut: cut.clone(),
            domain: "trace.records".into(),
            offset: 0,
            limit: 32,
        })
        .await;
    let Ok(MethodResult::CheckpointPage { page: headers }) = headers else {
        panic!("retained child root Trace headers: {headers:?}");
    };
    assert_eq!(&headers.read_cut, cut);
    let header = headers
        .items
        .iter()
        .find(|item| item.identity == request.id)
        .unwrap();
    let read = reopened
        .call(Method::ConversationCheckpointValueRead {
            target: reopened.target(),
            agent_id: Some(agent_id.clone()),
            cut: cut.clone(),
            domain: "trace.records".into(),
            item_offset: header.offset,
            path: Vec::new(),
            offset: 0,
            max_bytes: 65_536,
        })
        .await;
    let Ok(MethodResult::CheckpointValueChunk { chunk }) = read else {
        panic!("retained child Trace header read: {read:?}");
    };
    assert_eq!(&chunk.cut, cut);
    assert_eq!(chunk.item_offset, header.offset);
    let mut old_activation = cut.clone();
    old_activation.activation_id = Some(rustx::runtime::identity::SubagentId::new(
        "obsolete-activation",
    ));
    assert!(
        reopened
            .call(Method::ConversationCheckpointPage {
                target: reopened.target(),
                agent_id: Some(agent_id.clone()),
                cut: old_activation,
                domain: "trace.records".into(),
                offset: 0,
                limit: 32,
            })
            .await
            .is_err(),
        "a retained root page cannot select another activation"
    );
    let no_child_call = reopened
        .call(Method::AgentTraceLocateTool {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            locator: rustx::runtime_client::trace::TraceToolLocator {
                occurrence: rustx::observation::tool::RuntimeClientToolOccurrence {
                    locator: rustx::observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: request
                            .request
                            .as_ref()
                            .unwrap()
                            .assistant_message_id
                            .clone()
                            .expect(
                                "the native fixture request has its bounded provisional identity",
                            ),
                    },
                    block_index: rustx::message::types::ContentBlockIndex::new(0),
                },
                call_id: root_locator.call_id.clone(),
                tool_id: root_locator.tool_id.clone(),
            },
        })
        .await;
    assert!(
        matches!(
            no_child_call,
            Ok(MethodResult::TraceToolLocation { location: None })
        ),
        "a child's plain report cannot substitute for a parent's tool: {no_child_call:?}"
    );
    let request_id = request.id.clone();
    let trace_text = serde_json::to_string(&trace).unwrap();
    assert!(trace_text.contains("CHILD-ANSWER"));
    assert!(
        !trace_text.contains("please delegate"),
        "parent input must not enter child Trace"
    );
    let detail = reopened
        .call(Method::AgentTraceDetail {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            record_id: request_id.clone(),
        })
        .await;
    let Ok(MethodResult::DomainPage { page: detail_page }) = detail else {
        panic!("child request detail: {detail:?}");
    };
    // The bounded detail carries original content and collection sources on
    // each request message; the full reconstruction oracle omits those fields.
    let detail = detail_page.items[0]
        .value
        .as_ref()
        .expect("small inline trace fixture");
    assert_eq!(detail_page.items[0].identity, request_id);
    assert_eq!(detail["id"], request_id);
    assert_eq!(detail["kind"], "request");
    assert_eq!(detail_page.read_cut.conversation_id, child_conversation_id);
    let messages =
        original_child_request_messages(&mut reopened, &agent_id, &detail_page, &request_id).await;
    assert_ne!(messages, [] as [serde_json::Value; 0]);
    let mut task_in_original_messages = false;
    for message in &messages {
        let role: rustx::observation::trace::TraceMessageRole =
            serde_json::from_value(message["role"].clone()).expect("exact native message role");
        let identity: Option<rustx::runtime::identity::MessageId> =
            serde_json::from_value(message["message_id"].clone())
                .expect("exact native message identity");
        let _: Option<String> = serde_json::from_value(message["source"].clone())
            .expect("exact native user provenance");
        let blocks: Vec<rustx::observation::trace::TraceContentBlock> =
            rustx::observation::bounded::decode_domain_value(message["blocks"].clone())
                .expect("typed native message previews");
        task_in_original_messages |= blocks.iter().any(|block| {
            matches!(block, rustx::observation::trace::TraceContentBlock::Text { text }
                if text.text.contains("count the workspace files") && !text.truncated)
        });
        if message["provenance"]["type"] == "request_only" {
            assert_eq!(role, rustx::observation::trace::TraceMessageRole::User);
            assert!(identity.is_none());
            continue;
        }
        assert!(identity.is_some(), "this fixture has finite canonical IDs");
        let content: Vec<rustx::observation::cut::ContentBinding> =
            rustx::observation::bounded::decode_domain_value(message["content"].clone())
                .expect("original canonical content sources");
        let collections: Vec<rustx::observation::cut::CollectionFrontier> =
            rustx::observation::bounded::decode_domain_value(message["collections"].clone())
                .expect("original canonical collection frontiers");
        // Small original text is complete inline. Content bindings identify
        // deferred fields; an empty binding list does not erase provenance.
        assert!(
            content
                .iter()
                .all(|binding| { binding.content_ref.conversation_id == child_conversation_id })
        );
        assert_ne!(
            collections,
            [] as [rustx::observation::cut::CollectionFrontier; 0]
        );
        assert!(
            collections
                .iter()
                .all(|frontier| frontier.loaded <= frontier.total)
        );
        assert!(message["deferred"].is_boolean());
    }
    assert!(task_in_original_messages);
    let detail_text = serde_json::to_string(&(detail, &messages)).unwrap();
    assert!(detail_text.contains("count the workspace files"));
    assert!(!detail_text.contains("please delegate"));
    let older = reopened
        .call(Method::AgentTrace {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            before: Some(trace.records.last().unwrap().position.clone()),
            limit: 1,
            records: trace
                .records
                .iter()
                .map(|record| record.position.clone())
                .collect(),
        })
        .await;
    let Ok(MethodResult::Trace { page: older, .. }) = older else {
        panic!("child Trace paging: {older:?}");
    };
    assert_eq!(older.records.len(), 1);
    assert_eq!(older.updates.len(), trace.records.len());
    let invalid = reopened
        .call(Method::AgentTrace {
            target: reopened.target(),
            agent_id: agent_id.clone(),
            before: None,
            limit: 0,
            records: Vec::new(),
        })
        .await;
    assert!(
        invalid.is_err(),
        "child Trace enforces the same bounded read contract"
    );
    assert!(
        page.contains("count the workspace files"),
        "the child user task comes from its own durable Message Ledger"
    );
    assert!(
        page.contains("CHILD-ANSWER"),
        "the settled child answer is reconstructed from durable child state"
    );
    assert_eq!(
        server.attempt_count(),
        attempts_before_reopen,
        "reading durable child history issues no provider request"
    );
    let (status, stderr) = reopened.shutdown().await;
    assert!(
        status.success(),
        "the reopened parent closes cleanly: {status} stderr={stderr}"
    );
    if alias_root {
        use rustx::local_runtime::session::SessionCatalog;
        use rustx::local_runtime::session_deletion::DeletionTargetSnapshot;
        use rustx::runtime::local_storage::ProductRoot;
        let alias = root.path().join("private");
        let product = ProductRoot::existing(&alias).unwrap();
        let catalog = SessionCatalog::open_existing(&alias).unwrap().unwrap();
        let session = catalog.persisted_session_ids()[0].clone();
        let preflight = DeletionTargetSnapshot::inspect(&alias, &session).unwrap();
        assert_eq!(preflight.conversations().len(), 2);
        assert_eq!(
            preflight
                .conversations()
                .iter()
                .filter(|c| c.conversation_id == child_conversation_id)
                .count(),
            1
        );
        assert!(
            preflight
                .conversations()
                .iter()
                .all(|c| c.private_root.starts_with(product.root()))
        );
        let revision = *preflight.ownership_revision();
        drop(preflight);
        assert_eq!(
            *DeletionTargetSnapshot::inspect(product.root(), &session)
                .unwrap()
                .ownership_revision(),
            revision
        );
    }
}

#[derive(Clone, Copy)]
enum RunningChildInspection {
    None,
    KeepAttached,
    AttachThenDetach,
    AfterSettlement,
    EndpointUnavailable,
}

#[derive(Debug, PartialEq, Eq)]
struct ExecutionFingerprint {
    provider_attempts: u64,
    request_kinds: Vec<&'static str>,
    parent_final_context: String,
    child_state: rustx::runtime::subagent::SubagentState,
    child_answer_count: usize,
    parent_attempt_completed: bool,
}

fn request_kind(body: &str) -> &'static str {
    let has_tool_history =
        body.contains("\\\"role\\\":\\\"tool\\\"") || body.contains("\"role\":\"tool\"");
    if body.contains("CHILD-ANSWER") {
        "parent-final"
    } else if body.contains("please delegate hard parent death gate") && !has_tool_history {
        "parent-delegation"
    } else if body.contains("hard parent death gate") && !has_tool_history {
        "child-request"
    } else if has_tool_history {
        "parent-continuation"
    } else {
        "unexpected"
    }
}

/// Serializes the parent's captured provider context while normalizing the
/// runtime-generated clock reminder and exact fixture working directory. These
/// vary between sequential matrix runs; every other provider-visible byte must
/// stay identical when a child inspector is attached or detached.
fn normalized_parent_context(body: &str, workspace: &std::path::Path) -> String {
    let mut body: serde_json::Value = serde_json::from_str(body).expect("provider request is JSON");
    let messages = body["messages"]
        .as_array_mut()
        .expect("parent request has messages");
    let system = messages
        .iter_mut()
        .find(|message| message["role"] == "system")
        .expect("parent request has its default system prompt");
    let text = system["content"].as_str().expect("system prompt is text");
    // The runtime admits a canonical workspace before composing its prompt.
    let workspace = workspace
        .canonicalize()
        .expect("canonical fixture workspace");
    let cwd = format!("Current working directory: {}", workspace.display());
    assert_eq!(text.matches(&cwd).count(), 1);
    system["content"] = serde_json::Value::String(
        text.replace(&cwd, "Current working directory: <fixture-workspace>"),
    );
    for message in messages {
        let Some(content) = message["content"].as_array_mut() else {
            continue;
        };
        for block in content {
            let Some(text) = block["text"].as_str() else {
                continue;
            };
            if text.starts_with("<system-reminder>") {
                block["text"] = serde_json::Value::String(
                    "<system-reminder>volatile clock reminder</system-reminder>".to_owned(),
                );
            }
        }
    }
    serde_json::to_string(&body["messages"]).expect("parent provider messages serialize")
}

/// Runs the same gated child workload with each inspection lifetime. The
/// provider gate is the deterministic attachment frontier: the child is known
/// to be running, but no terminal response can arrive until the test releases
/// it. The matrix also runs once with the child's live inspection bind
/// deliberately rejected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn running_child_inspection_is_execution_independent() {
    async fn run(mode: RunningChildInspection, same_attempt: bool) -> ExecutionFingerprint {
        let gate = crate::common::HeaderGate::new();
        let gate_for_server = Arc::clone(&gate);
        let continuation_gate = crate::common::HeaderGate::new();
        let continuation_for_server = Arc::clone(&continuation_gate);
        let final_gate = crate::common::HeaderGate::new();
        let final_for_server = Arc::clone(&final_gate);
        let server = crate::common::FixtureServer::start_with_body(move |_attempt, _head, body| {
            let reply = hard_parent_death_route(body, &gate_for_server);
            match request_kind(body) {
                "parent-continuation" => {
                    reply.with_header_gate(Arc::clone(&continuation_for_server))
                }
                "parent-final" => reply.with_header_gate(Arc::clone(&final_for_server)),
                _ => reply,
            }
        })
        .await;
        let root = tempfile::tempdir().expect("temp root");
        // Exercise a workspace alias on Linux too, so macOS's /var versus
        // /private/var normalization does not remain platform-only coverage.
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).expect("physical workspace");
        let workspace_alias = root.path().join("workspace-alias");
        std::os::unix::fs::symlink(&workspace, &workspace_alias).expect("workspace alias");
        let models = models_json(&server.url("/v1"));
        let mut parent = launch_parent(
            root.path(),
            &workspace_alias,
            &models,
            SESSION_TOML,
            "subagent-secret",
            None,
            matches!(mode, RunningChildInspection::EndpointUnavailable),
        )
        .await;

        parent.attach().await;
        parent
            .start_turn("please delegate hard parent death gate")
            .await;

        tokio::time::timeout(LIVENESS, gate.wait_entered())
            .await
            .expect("the child reaches the gated provider response");

        let (child_conversation_id, parent_before_inspection) = loop {
            let snapshot = parent.snapshot().await;
            if let Some(child_conversation_id) = snapshot
                .agents
                .iter()
                .find(|child| {
                    child.activation_state == rustx::runtime::subagent::SubagentState::Running
                })
                .map(|child| child.child_conversation_id.clone())
            {
                break (child_conversation_id, snapshot);
            }
            tokio::task::yield_now().await;
        };
        tokio::time::timeout(LIVENESS, async {
            loop {
                if server.request_bodies().len() == 3 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the parent continuation reaches its deterministic fixture");
        // Live Trace belongs to the Child's own endpoint. Refusing that endpoint
        // is explicit observation unavailability and never changes execution.
        let current_agent = tokio::time::timeout(LIVENESS, async {
            loop {
                let snapshot = parent.snapshot().await;
                if let Some(agent) = snapshot.agents.into_iter().find(|agent| {
                    matches!(
                        agent.observation.activity,
                        rustx::runtime::subagent::SubagentActivity::Model { .. }
                    ) && agent.observation.attempt_id.is_some()
                }) {
                    break agent;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("child publishes exact live request activity");
        let trace = parent
            .call(Method::AgentTrace {
                target: parent.target(),
                agent_id: current_agent.agent_id.clone(),
                before: None,
                limit: 32,
                records: Vec::new(),
            })
            .await;
        if matches!(mode, RunningChildInspection::EndpointUnavailable) {
            assert!(
                matches!(trace,
                    Err(ref failure) if matches!(&failure.error.data,
                        Some(ErrorData::ObservationUnavailable { diagnostic })
                            if diagnostic.starts_with("child observation:")
                    )
                ),
                "refused Child endpoint is explicit unavailable: {trace:?}"
            );
        } else {
            let Ok(MethodResult::Trace { page: trace, .. }) = trace else {
                panic!("running child Trace: {trace:?}");
            };
            let requests: Vec<_> = trace
                .records
                .iter()
                .filter(|record| record.kind == rustx::observation::trace::TraceKind::Request)
                .collect();
            assert_ne!(requests, [] as [&rustx::observation::trace::TraceRecord; 0]);
            assert_eq!(
                requests.last().unwrap().state,
                rustx::observation::trace::TraceState::Running
            );
            assert_eq!(
                requests.last().unwrap().location.attempt_id,
                current_agent.observation.attempt_id
            );
            let detail = parent
                .call(Method::AgentTraceDetail {
                    target: parent.target(),
                    agent_id: current_agent.agent_id.clone(),
                    record_id: requests.last().unwrap().id.clone(),
                })
                .await;
            assert!(matches!(
                detail,
                Ok(MethodResult::DomainPage {page}) if !page.items.is_empty()
            ));
        }

        let provider_attempts_before_inspection = server.attempt_count();
        assert_eq!(
            provider_attempts_before_inspection, 3,
            "the gated workload has exactly parent, child, and parent-continuation requests"
        );

        // The retained internal inspection route is the running child's own
        // read-only socket; there is no inspector process. Its routing state
        // is disposable: exactly one socket and one locked liveness lease exist
        // while the child runs, unless its endpoint bind was refused.
        let runtime_root = root.path().join("private");
        let lease = liveness_lease(&runtime_root);
        assert_eq!(
            lease_is_held(&lease),
            Some(true),
            "the running child holds its liveness lease"
        );
        let mut inspector = match mode {
            RunningChildInspection::KeepAttached | RunningChildInspection::AttachThenDetach => {
                let socket = live_sockets(&runtime_root)
                    .pop()
                    .expect("the running child owns an inspection socket");
                let mut inspector = LiveInspector::connect(&socket).await;
                let snapshot = inspector.initialize(&child_conversation_id).await;
                assert!(
                    snapshot.messages.iter().any(|message| matches!(
                        message,
                        rustx::message::types::MessageBlock::User(user)
                            if user.content.iter().any(|block| matches!(
                                block,
                                rustx::message::types::UserContentBlock::Text(text)
                                    if text.text.contains("hard parent death gate")
                            ))
                    )),
                    "the running inspector reads the child's own user message"
                );
                inspector.assert_read_only().await;
                Some((inspector, socket))
            }
            RunningChildInspection::EndpointUnavailable => {
                assert!(
                    live_sockets(&runtime_root).is_empty(),
                    "a refused bind leaves no endpoint, while the lease above still \
                     distinguishes the live child from a gone one"
                );
                None
            }
            RunningChildInspection::None | RunningChildInspection::AfterSettlement => None,
        };
        assert_eq!(
            server.attempt_count(),
            provider_attempts_before_inspection,
            "inspection makes no provider request and starts no turn"
        );

        if matches!(mode, RunningChildInspection::AttachThenDetach) {
            let (mut inspector, socket) = inspector
                .take()
                .expect("attach-then-detach keeps the inspection connection");
            inspector.detach().await;
            drop(inspector);
            // Reconnecting attaches afresh; an abrupt disconnect (no detach)
            // then cancels nothing.
            let mut reconnected = LiveInspector::connect(&socket).await;
            reconnected.initialize(&child_conversation_id).await;
            drop(reconnected);
            assert_eq!(
                server.attempt_count(),
                provider_attempts_before_inspection,
                "detaching and disconnecting make no provider request"
            );
        }

        let (parent_after_inspection, inspection_cursor) = parent.snapshot_with_cursor().await;
        assert!(
            parent_after_inspection
                .messages
                .starts_with(&parent_before_inspection.messages),
            "inspection does not rewrite the parent's canonical history"
        );
        assert_eq!(
            parent_after_inspection
                .messages
                .iter()
                .filter(|message| match message {
                    rustx::message::types::MessageBlock::User(user) => {
                        user.content.iter().any(|block| {
                            matches!(
                                block,
                                rustx::message::types::UserContentBlock::Text(text)
                                    if text.text.contains("CHILD-ANSWER")
                            )
                        })
                    }
                    _ => false,
                })
                .count(),
            0,
            "inspection does not copy child messages into the parent"
        );
        assert_eq!(
            parent_after_inspection
                .agents
                .iter()
                .find(|child| child.child_conversation_id == child_conversation_id)
                .map(|child| child.activation_state),
            Some(rustx::runtime::subagent::SubagentState::Running),
            "inspection does not change child lifecycle"
        );

        parent.subscribe(inspection_cursor).await;
        let preceding_attempt = parent_before_inspection
            .attempt
            .as_ref()
            .expect("the delegating parent attempt exists")
            .attempt_id
            .clone()
            .expect("exact native fixture attempt identity");
        // Force both legal mailbox frontiers. Provider-request arrival alone
        // does not prove the delegating attempt has settled: a pending child
        // answer can be adopted by its next safe-boundary drain.
        if same_attempt {
            gate.release();
        } else {
            continuation_gate.release();
        }
        tokio::time::timeout(LIVENESS, async {
            loop {
                let snapshot = parent.snapshot().await;
                let ready = if same_attempt {
                    snapshot.agents.iter().any(|child|
                        child.child_conversation_id == child_conversation_id
                        && child.activation_state == rustx::runtime::subagent::SubagentState::Succeeded)
                } else {
                    snapshot.attempt.as_ref().is_some_and(|attempt|
                        attempt.attempt_id.as_ref() == Some(&preceding_attempt) && matches!(attempt.phase,
                            rustx::runtime_client::snapshot::RuntimeClientAttemptPhase::Settled {
                                outcome: rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }
                            }))
                };
                if ready { break; }
            }
        }).await.expect("the controlled mailbox frontier is reached");
        if same_attempt {
            continuation_gate.release();
        } else {
            gate.release();
        }
        tokio::time::timeout(LIVENESS, final_gate.wait_entered())
            .await
            .expect("the child answer reaches the parent's final provider request");
        // The final response is held, so this snapshot names the actual
        // answering attempt before its terminal event can race the reader.
        let snapshot = parent.snapshot().await;
        let final_attempt = snapshot
            .attempt
            .expect("answering attempt")
            .attempt_id
            .expect("the answering attempt has its bounded native identity");
        assert_eq!(
            final_attempt == preceding_attempt,
            same_attempt,
            "the gates exercise both same-attempt drain and fresh-attempt admission"
        );
        final_gate.release();
        // Neither an earlier settled attempt nor an assumed new identity is
        // completion proof. Await this final request's native terminal event.
        tokio::time::timeout(LIVENESS, async {
            loop {
                let event = parent.next_event().await;
                if event.facts().iter().any(|fact|matches!(fact,
                    rustx::runtime_client::event::RuntimeClientEvent::AttemptSettled {
                        attempt_id,
                        outcome: rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }
                    } if *attempt_id == final_attempt
                )) { break; }
            }
        }).await.expect("the child-answer attempt settles through its event channel");
        let final_snapshot = parent.snapshot().await;
        let child_state = final_snapshot
            .agents
            .iter()
            .find(|child| child.child_conversation_id == child_conversation_id)
            .expect("the child remains in the parent projection")
            .activation_state;
        let parent_attempt_completed = final_snapshot.attempt.as_ref().is_some_and(|attempt| {
            matches!(
                &attempt.phase,
                rustx::runtime_client::snapshot::RuntimeClientAttemptPhase::Settled {
                    outcome: rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }
                }
            )
        });
        let mut request_kinds = server
            .request_bodies()
            .iter()
            .map(|body| request_kind(body))
            .collect::<Vec<_>>();
        request_kinds.sort_unstable();
        let parent_final_context = server
            .request_bodies()
            .into_iter()
            .find(|body| request_kind(body) == "parent-final")
            .map(|body| {
                normalized_parent_context(&body, &workspace_alias)
                    .replace(
                        final_snapshot.conversation_id.as_str(),
                        "parent-conversation",
                    )
                    .replace(child_conversation_id.as_str(), "child-conversation")
            })
            .expect("the parent final request exists");
        let fingerprint = ExecutionFingerprint {
            provider_attempts: server.attempt_count(),
            request_kinds,
            parent_final_context,
            child_state,
            child_answer_count: final_snapshot
                .messages
                .iter()
                .filter(|message| match message {
                    rustx::message::types::MessageBlock::User(user) => {
                        user.content.iter().any(|block| {
                            matches!(
                                block,
                                rustx::message::types::UserContentBlock::Text(text)
                                    if text.text.contains("CHILD-ANSWER")
                            )
                        })
                    }
                    _ => false,
                })
                .count(),
            parent_attempt_completed,
        };

        // The owner's explicit drain waits for the settled child process, so
        // afterwards the child's disposable routing state must be settled:
        // no socket survives, the lease is released, and a held connection
        // has been closed by the child's own shutdown.
        let (status, stderr) = parent.shutdown().await;
        assert!(
            status.success(),
            "parent closes cleanly after inspection: {status} stderr={stderr}"
        );
        assert!(
            live_sockets(&runtime_root).is_empty(),
            "child shutdown removes its inspection socket"
        );
        assert_ne!(
            lease_is_held(&lease),
            Some(true),
            "child shutdown releases its liveness lease"
        );
        if let Some((mut inspector, socket)) = inspector {
            assert!(
                inspector.closed().await,
                "child shutdown settles a held inspection connection"
            );
            assert!(
                tokio::net::UnixStream::connect(&socket).await.is_err(),
                "nothing attaches to a retired child"
            );
        }
        assert_eq!(
            server.attempt_count(),
            fingerprint.provider_attempts,
            "inspection settlement makes no provider request"
        );
        fingerprint
    }

    for same_attempt in [true, false] {
        let without_inspector = Box::pin(run(RunningChildInspection::None, same_attempt)).await;
        let inspector_attached =
            Box::pin(run(RunningChildInspection::KeepAttached, same_attempt)).await;
        let attach_then_detach =
            Box::pin(run(RunningChildInspection::AttachThenDetach, same_attempt)).await;
        let routing_after_settlement =
            Box::pin(run(RunningChildInspection::AfterSettlement, same_attempt)).await;
        let endpoint_unavailable = Box::pin(run(
            RunningChildInspection::EndpointUnavailable,
            same_attempt,
        ))
        .await;

        assert_eq!(without_inspector, inspector_attached);
        assert_eq!(without_inspector, attach_then_detach);
        assert_eq!(without_inspector, routing_after_settlement);
        assert_eq!(
            without_inspector, endpoint_unavailable,
            "an unavailable observation endpoint changes no semantic execution"
        );
        assert_eq!(without_inspector.provider_attempts, 4);
        assert_eq!(
            without_inspector.request_kinds,
            vec![
                "child-request",
                "parent-continuation",
                "parent-delegation",
                "parent-final"
            ]
        );
        assert_eq!(
            without_inspector.child_state,
            rustx::runtime::subagent::SubagentState::Succeeded
        );
        assert_eq!(without_inspector.child_answer_count, 1);
        assert!(without_inspector.parent_attempt_completed);
    }
}

/// A real parent process is killed with SIGKILL while its real child is
/// blocked in a deterministic provider response. The child observes control
/// EOF, drains, and exits; the next runtime boot classifies the durable
/// nonterminal ownership as Interrupted exactly once, without adoption,
/// replay, or relaunch.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn hard_parent_death_terminates_child_and_recovery_is_idempotent() {
    Box::pin(hard_parent_death_recovery(false)).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hard_parent_and_child_death_without_native_proof_remains_unavailable() {
    Box::pin(hard_parent_death_recovery(true)).await;
}

#[cfg(unix)]
#[allow(clippy::too_many_lines)]
async fn hard_parent_death_recovery(kill_child_without_drain: bool) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    use std::os::unix::process::ExitStatusExt;

    let gate = crate::common::HeaderGate::new();
    let gate_for_server = Arc::clone(&gate);
    let server = crate::common::FixtureServer::start_with_body(move |_attempt, _head, body| {
        hard_parent_death_route(body, &gate_for_server)
    })
    .await;
    let root = tempfile::tempdir().expect("temp root");
    let models = models_json(&server.url("/v1"));

    let mut parent = spawn_parent(root.path(), &models, SESSION_TOML, "subagent-secret").await;
    parent.attach().await;
    let session_id = parent.session_id.clone();
    parent
        .start_turn("please delegate hard parent death gate")
        .await;

    // The provider gate is reached only by the child's model request, so this
    // is a deterministic nonterminal frontier rather than a timing guess.
    tokio::time::timeout(LIVENESS, gate.wait_entered())
        .await
        .expect("the child must reach the gated provider response");
    let parent_pid = parent.child.id().expect("parent pid");
    let child_pids = wait_for_direct_subagent(parent_pid).await;
    assert_eq!(child_pids.len(), 1, "one real child process is owned");
    let snapshot = parent.snapshot().await;
    assert_eq!(snapshot.agents.len(), 1);
    let admitted = &snapshot.agents[0];
    assert_eq!(admitted.state, rustx::runtime::subagent::AgentState::Active);
    let agent_id = admitted.agent_id.clone();
    let child_conversation_id = admitted.child_conversation_id.clone();
    let activation_id = admitted.activation_id.clone();
    assert_eq!(admitted.current_activation.as_ref(), Some(&activation_id));

    if kill_child_without_drain {
        // Stop at the observed provider gate before killing the parent. A
        // confirmed stopped process cannot race EOF into a quiescent receipt.
        kill(
            Pid::from_raw(i32::try_from(child_pids[0]).unwrap()),
            Signal::SIGSTOP,
        )
        .unwrap();
        tokio::time::timeout(LIVENESS, async {
            while !matches!(process_state(child_pids[0]), Some('T' | 't')) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("child reaches the kernel stop gate");
        // Freeze the parent's physical driver too. The child can now be
        // killed before the parent without allowing a reap/terminal commit.
        // This also avoids the kernel's orphaned-stopped-group SIGHUP racing
        // a second signal after parent death.
        kill(
            Pid::from_raw(i32::try_from(parent_pid).unwrap()),
            Signal::SIGSTOP,
        )
        .unwrap();
        tokio::time::timeout(LIVENESS, async {
            while !matches!(process_state(parent_pid), Some('T' | 't')) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("parent driver reaches the kernel stop gate");
        kill(
            Pid::from_raw(i32::try_from(child_pids[0]).unwrap()),
            Signal::SIGKILL,
        )
        .unwrap();
    }

    // This is an actual abrupt parent death: no Runtime Client Shutdown and
    // no graceful transport EOF are sent before SIGKILL.
    kill(
        Pid::from_raw(i32::try_from(parent_pid).expect("pid fits")),
        Signal::SIGKILL,
    )
    .expect("SIGKILL the real parent");
    let parent_status = tokio::time::timeout(LIVENESS, parent.child.wait())
        .await
        .expect("hard-killed parent must be waitable")
        .expect("wait parent");
    assert_eq!(parent_status.signal(), Some(Signal::SIGKILL as i32));
    parent.close_input();

    // The child's only route to semantic completion is the parent control
    // socket. It must leave after EOF while the provider response remains
    // gated; then release the server task's held socket response.
    wait_for_no_running_processes(&child_pids).await;
    gate.release();

    // Reopen the same durable conversation. Recovery has no child process to
    // adopt and publishes one Runtime-authored Interrupted inbound.
    let mut recovered = reopen_parent(
        root.path(),
        &models,
        SESSION_TOML,
        "subagent-secret",
        &session_id,
    )
    .await;
    recovered.attach().await;

    let mut recovered_snapshot = None;
    for _ in 0..4_000 {
        let snapshot = recovered.snapshot().await;
        let interrupted = snapshot
            .messages
            .iter()
            .filter(|message| has_runtime_interrupted_notice(message))
            .count();
        if interrupted == 1 {
            recovered_snapshot = Some(snapshot);
            break;
        }
        tokio::task::yield_now().await;
    }
    let snapshot = recovered_snapshot.expect("recovery notice must become observable");
    assert_eq!(
        snapshot
            .messages
            .iter()
            .filter(|message| has_runtime_interrupted_notice(message))
            .count(),
        1,
        "recovery publishes exactly one Interrupted notice"
    );
    assert_eq!(
        snapshot.agents.len(),
        1,
        "recovery retains the durable Agent"
    );
    let agent = &snapshot.agents[0];
    assert_eq!(agent.agent_id, agent_id);
    assert_eq!(agent.child_conversation_id, child_conversation_id);
    assert_eq!(agent.activation_id, activation_id);
    let expected_state = if kill_child_without_drain {
        rustx::runtime::subagent::AgentState::Unavailable
    } else {
        rustx::runtime::subagent::AgentState::Inactive
    };
    let expected_current = kill_child_without_drain.then_some(activation_id.clone());
    assert_eq!(agent.state, expected_state);
    assert_eq!(agent.current_activation, expected_current);
    assert_eq!(
        agent.activation_state,
        rustx::runtime::subagent::SubagentState::Interrupted
    );
    assert!(
        !snapshot.messages.iter().any(|message| match message {
            rustx::message::types::MessageBlock::User(user) => user.content.iter().any(|block| {
                matches!(
                    block,
                    rustx::message::types::UserContentBlock::Text(text)
                        if text.text.contains("CHILD-ANSWER")
                )
            }),
            _ => false,
        }),
        "recovery never fabricates the gated child success"
    );
    assert!(
        direct_subagent_pids(recovered.child.id().expect("restarted parent pid")).is_empty(),
        "recovery never relaunches the old child"
    );

    let wait = recovered
        .call(Method::AgentWait {
            target: recovered.target(),
            agent_id: agent_id.clone(),
        })
        .await;
    if kill_child_without_drain {
        assert!(is_agent_settlement(&wait), "{wait:?}");
        let response = recovered
            .call(Method::AgentSendMessage {
                target: recovered.target(),
                agent_id: agent_id.clone(),
                message: "cannot overlap unproven old ownership".into(),
                attachments: Vec::new(),
            })
            .await;
        assert!(is_agent_settlement(&response), "{response:?}");
    } else {
        assert!(
            wait.is_ok(),
            "native orphan drain proof satisfies wait without inventing an answer: {wait:?}"
        );
    }
    assert_recovered_shutdown(recovered.shutdown().await, kill_child_without_drain);

    // A second restart must observe the absorbing terminal identity and must
    // not publish a second Runtime notice or relaunch anything.
    let mut repeated = reopen_parent(
        root.path(),
        &models,
        SESSION_TOML,
        "subagent-secret",
        &session_id,
    )
    .await;
    repeated.attach().await;
    let snapshot = repeated.snapshot().await;
    assert_eq!(
        snapshot
            .messages
            .iter()
            .filter(|message| has_runtime_interrupted_notice(message))
            .count(),
        1,
        "repeated restart is idempotent"
    );
    assert_eq!(snapshot.agents.len(), 1);
    let agent = &snapshot.agents[0];
    assert_eq!(agent.agent_id, agent_id);
    assert_eq!(agent.child_conversation_id, child_conversation_id);
    assert_eq!(agent.activation_id, activation_id);
    assert_eq!(agent.state, expected_state);
    assert_eq!(agent.current_activation, expected_current);
    assert_eq!(
        agent.activation_state,
        rustx::runtime::subagent::SubagentState::Interrupted
    );
    assert_eq!(
        direct_subagent_pids(repeated.child.id().expect("repeated pid")),
        [] as [u32; 0]
    );
    assert_recovered_shutdown(repeated.shutdown().await, kill_child_without_drain);
}

/// The owner's drain is the settlement boundary: missing physical proof
/// fails closed (non-zero exit naming the unresolved settlement) instead of
/// being reported as a graceful shutdown.
#[cfg(unix)]
fn assert_recovered_shutdown((status, stderr): (std::process::ExitStatus, String), unproven: bool) {
    if unproven {
        assert_eq!(status.code(), Some(2), "{stderr}");
        assert!(
            stderr.contains("physical settlement is unresolved"),
            "missing physical proof fails closed: {stderr}"
        );
    } else {
        assert!(
            status.success(),
            "reconciled physical containment permits graceful shutdown: {stderr}"
        );
    }
}

fn is_agent_settlement(
    outcome: &Result<MethodResult, rustx::app_server::protocol::Failure>,
) -> bool {
    matches!(
        outcome,
        Err(failure) if matches!(failure.error.data, Some(ErrorData::AgentSettlement { .. }))
    )
}

/// The running child's live inspection sockets under the parent runtime root:
/// disposable routing state, observed from outside without deriving its name.
fn live_sockets(runtime_root: &std::path::Path) -> Vec<std::path::PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    std::fs::read_dir(runtime_root)
        .expect("runtime root")
        .map(|entry| entry.expect("runtime root entry"))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_socket()))
        .map(|entry| entry.path())
        .collect()
}

/// The single child liveness lease under the parent runtime root.
fn liveness_lease(runtime_root: &std::path::Path) -> std::path::PathBuf {
    fn visit(directory: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("read runtime directory") {
            let path = entry.expect("runtime entry").path();
            if path.is_dir() {
                visit(&path, found);
            } else if path
                .file_name()
                .is_some_and(|name| name == ".inspection-live")
            {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    visit(runtime_root, &mut found);
    assert_eq!(
        found.len(),
        1,
        "exactly one child liveness lease: {found:?}"
    );
    found.pop().unwrap()
}

/// Whether some process holds the child liveness lease. The probe takes a
/// shared non-blocking lock, which only an exclusive holder refuses.
fn lease_is_held(path: &std::path::Path) -> Option<bool> {
    use nix::fcntl::{Flock, FlockArg};
    let file = std::fs::File::open(path).ok()?;
    match Flock::lock(file, FlockArg::LockSharedNonblock) {
        Ok(lock) => {
            drop(lock);
            Some(false)
        }
        Err((_, nix::errno::Errno::EWOULDBLOCK)) => Some(true),
        Err((_, error)) => panic!("probe {}: {error}", path.display()),
    }
}

/// One read-only client of a running child's internal inspection socket,
/// speaking the child's Runtime Client JSONL framing.
struct LiveInspector {
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
    next_id: u64,
}

impl LiveInspector {
    async fn connect(socket: &std::path::Path) -> Self {
        use tokio::io::AsyncBufReadExt;
        let stream = tokio::net::UnixStream::connect(socket)
            .await
            .expect("connect the child inspection socket");
        let (reader, writer) = stream.into_split();
        Self {
            lines: tokio::io::BufReader::new(reader).lines(),
            writer,
            next_id: 1,
        }
    }

    async fn call(
        &mut self,
        build: impl FnOnce(
            rustx::runtime_client::RequestId,
        ) -> rustx::runtime_client::RuntimeClientRequest,
    ) -> rustx::runtime_client::RuntimeClientResponse {
        use tokio::io::AsyncWriteExt;
        let id = self.next_id;
        self.next_id += 1;
        let request = serde_json::to_string(&build(rustx::runtime_client::RequestId::new(id)))
            .expect("serialize the inspection request");
        tokio::time::timeout(LIVENESS, async {
            self.writer
                .write_all(format!("{request}\n").as_bytes())
                .await
                .expect("write the inspection request");
            loop {
                let record = self
                    .lines
                    .next_line()
                    .await
                    .expect("read the inspection socket")
                    .expect("the inspection socket answers");
                let value: serde_json::Value = serde_json::from_str(&record).expect("JSONL record");
                if value.get("id").is_some() {
                    let response: rustx::runtime_client::RuntimeClientResponse =
                        serde_json::from_value(value).expect("inspection response");
                    assert_eq!(response.id.get(), id, "responses correlate");
                    return response;
                }
            }
        })
        .await
        .expect("the child inspection endpoint must answer")
    }

    /// Attaches read-only to the exact running child.
    async fn initialize(
        &mut self,
        child: &rustx::runtime::identity::ConversationId,
    ) -> rustx::runtime_client::RuntimeClientSnapshot {
        let response = self
            .call(
                |id| rustx::runtime_client::RuntimeClientRequest::Initialize {
                    id,
                    protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
                },
            )
            .await;
        let Some(rustx::runtime_client::RuntimeClientResult::Initialized {
            conversation_id, ..
        }) = response.result
        else {
            panic!("running child inspection initializes: {response:?}");
        };
        assert_eq!(&conversation_id, child, "the exact running child");
        let checkpoint = self
            .call(|id| rustx::runtime_client::RuntimeClientRequest::CheckpointGet { id })
            .await;
        let Some(rustx::runtime_client::RuntimeClientResult::Checkpoint { checkpoint }) =
            checkpoint.result
        else {
            panic!("bounded explicit child checkpoint")
        };
        checkpoint.snapshot
    }

    /// Mutation and new work are refused before dispatch.
    async fn assert_read_only(&mut self) {
        for response in [
            self.call(
                |id| rustx::runtime_client::RuntimeClientRequest::CancelCurrentAttempt { id },
            )
            .await,
            self.call(
                |id| rustx::runtime_client::RuntimeClientRequest::SubmitInbound {
                    id,
                    content: vec![rustx::message::types::UserContentBlock::Text(
                        rustx::message::content::TextBlock {
                            text: "an inspector must not start a turn".into(),
                        },
                    )],
                },
            )
            .await,
        ] {
            assert!(
                matches!(
                    &response.error,
                    Some(rustx::runtime_client::RuntimeClientError::InvalidState { message })
                        if message == "conversation inspection is read-only"
                ),
                "{response:?}"
            );
        }
    }

    async fn detach(&mut self) {
        let response = self
            .call(|id| rustx::runtime_client::RuntimeClientRequest::Detach { id })
            .await;
        assert_eq!(
            response.result,
            Some(rustx::runtime_client::RuntimeClientResult::Detached)
        );
    }

    /// Whether the child closed this connection.
    async fn closed(&mut self) -> bool {
        tokio::time::timeout(LIVENESS, self.lines.next_line())
            .await
            .expect("the held connection resolves")
            .is_ok_and(|line| line.is_none())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn child_durable_trace_reads_survive_live_to_exit_with_live_cut() {
    let gate = crate::common::HeaderGate::new();
    let gate_for_server = Arc::clone(&gate);
    let server = crate::common::FixtureServer::start_with_body(move |_attempt, _head, body| {
        hard_parent_death_route(body, &gate_for_server)
    })
    .await;
    let root = tempfile::tempdir().expect("temp root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let models = models_json(&server.url("/v1"));
    let mut parent = launch_parent(
        root.path(),
        &workspace,
        &models,
        SESSION_TOML,
        "subagent-secret",
        None,
        false,
    )
    .await;
    parent.attach().await;
    parent
        .start_turn("please delegate hard parent death gate")
        .await;

    tokio::time::timeout(LIVENESS, gate.wait_entered())
        .await
        .expect("child reaches gated provider request");

    let live_agent = tokio::time::timeout(LIVENESS, async {
        loop {
            let snapshot = parent.snapshot().await;
            if let Some(agent) = snapshot.agents.into_iter().find(|agent| {
                agent.activation_state == rustx::runtime::subagent::SubagentState::Running
                    && matches!(
                        agent.observation.activity,
                        rustx::runtime::subagent::SubagentActivity::Model { .. }
                    )
            }) {
                break agent;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("running child with live model request");

    let Ok(MethodResult::Trace {
        page: live_trace, ..
    }) = parent
        .call(Method::AgentTrace {
            target: parent.target(),
            agent_id: live_agent.agent_id.clone(),
            before: None,
            limit: 32,
            records: Vec::new(),
        })
        .await
    else {
        panic!("live child trace");
    };
    let live_cut = live_trace.read_cut.clone().expect("live child trace cut");
    assert!(
        live_cut.revision > 0,
        "live child trace must issue revision > 0 cut"
    );
    assert_eq!(
        live_cut.activation_id.as_ref(),
        Some(&live_agent.activation_id)
    );
    let request_record = live_trace
        .records
        .iter()
        .find(|record| record.kind == rustx::observation::trace::TraceKind::Request)
        .expect("child request record")
        .clone();
    let request_seq = request_record
        .id
        .strip_prefix("trace:")
        .expect("trace sequence")
        .to_owned();
    let prompt_domain =
        format!("trace.records.{request_seq}.detail.request.effective_system_prompt");
    let tools_domain = format!("trace.records.{request_seq}.detail.request.tools");
    let messages_domain = format!("trace.records.{request_seq}.detail.request.messages");

    let child_workflow_instance = rustx::runtime::workflow::WorkflowNodeInstance {
        block: rustx::runtime::workflow::WorkflowBlockInstance {
            run: rustx::runtime::workflow::WorkflowRunId {
                conversation_id: live_agent.child_conversation_id.clone(),
                invocation: 1,
                origin: rustx::runtime::workflow::WorkflowRunOrigin::Tool {
                    attempt_id: rustx::runtime::identity::AttemptId::new("absent-workflow"),
                },
            },
            definition: rustx::runtime::workflow::WorkflowDefinitionPath {
                workflow_id: rustx::runtime::workflow::WorkflowId::parse("absent").unwrap(),
                blocks: Vec::new(),
            },
            invocations: vec![0],
        },
        node: "start".into(),
        visit: 1,
    };

    let Ok(MethodResult::DomainPage { page: live_detail }) = parent
        .call(Method::AgentTraceDetail {
            target: parent.target(),
            agent_id: live_agent.agent_id.clone(),
            record_id: request_record.id.clone(),
        })
        .await
    else {
        panic!("live AgentTraceDetail");
    };
    assert_eq!(
        live_detail.read_cut.activation_id.as_ref(),
        Some(&live_agent.activation_id)
    );
    assert_eq!(live_detail.total, 1);

    let mut content_ref = live_detail
        .items
        .iter()
        .flat_map(|item| &item.content)
        .map(|binding| binding.content_ref.as_ref())
        .find(|reference| {
            !matches!(
                reference.source,
                rustx::observation::content::ContentSource::LivePublicationPrefix { .. }
            )
        })
        .cloned();

    for domain in [&prompt_domain, &tools_domain, &messages_domain] {
        let Ok(MethodResult::CheckpointPage { page }) = parent
            .call(Method::ConversationCheckpointPage {
                target: parent.target(),
                agent_id: Some(live_agent.agent_id.clone()),
                cut: live_cut.clone(),
                domain: domain.clone(),
                offset: 0,
                limit: 32,
            })
            .await
        else {
            panic!("live ConversationCheckpointPage for {domain}");
        };
        assert_eq!(page.read_cut, live_cut);
        if content_ref.is_none() {
            content_ref = page
                .items
                .iter()
                .flat_map(|item| &item.content)
                .map(|binding| binding.content_ref.as_ref())
                .find(|reference| {
                    !matches!(
                        reference.source,
                        rustx::observation::content::ContentSource::LivePublicationPrefix { .. }
                    )
                })
                .cloned();
        }
    }
    let Ok(MethodResult::CheckpointValueChunk { chunk: live_chunk }) = parent
        .call(Method::ConversationCheckpointValueRead {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            cut: live_cut.clone(),
            domain: prompt_domain.clone(),
            item_offset: 0,
            path: Vec::new(),
            offset: 0,
            max_bytes: 4096,
        })
        .await
    else {
        panic!("live ConversationCheckpointValueRead");
    };
    assert_eq!(live_chunk.cut, live_cut);
    assert!(live_chunk.readable_end > 0);

    let wf_live = parent
        .call(Method::ConversationWorkflowTraceNode {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            cut: live_cut.clone(),
            instance: child_workflow_instance.clone(),
        })
        .await;
    assert!(
        matches!(wf_live, Ok(MethodResult::WorkflowTraceNode { node: None })),
        "live ConversationWorkflowTraceNode: {wf_live:?}"
    );

    let content_ref = if let Some(reference) = content_ref {
        reference
    } else {
        let Ok(MethodResult::CheckpointPage { page: blocks }) = parent
            .call(Method::ConversationCheckpointPage {
                target: parent.target(),
                agent_id: Some(live_agent.agent_id.clone()),
                cut: live_cut.clone(),
                domain: "messages.ledger:1.blocks".into(),
                offset: 0,
                limit: 32,
            })
            .await
        else {
            panic!("live child message blocks page");
        };
        assert_eq!(blocks.read_cut, live_cut);
        blocks
            .items
            .iter()
            .flat_map(|item| &item.content)
            .map(|binding| binding.content_ref.as_ref())
            .find(|reference| {
                !matches!(
                    reference.source,
                    rustx::observation::content::ContentSource::LivePublicationPrefix { .. }
                )
            })
            .cloned()
            .unwrap_or_else(|| rustx::observation::content::ContentRef {
                conversation_id: live_agent.child_conversation_id.clone(),
                source: rustx::observation::content::ContentSource::CanonicalMessageBlock {
                    component: rustx::observation::content::CanonicalContentComponent::Payload,
                    locator:
                        rustx::observation::content::CanonicalContentLocator::ByLedgerPosition {
                            position: 1,
                        },
                    block_index: rustx::message::types::ContentBlockIndex::new(0),
                },
                representation: rustx::observation::content::ContentRepresentation::Utf8Text,
                content_revision: 1,
                readable_end: 1,
            })
    };

    let Ok(MethodResult::ContentChunk {
        chunk: live_content,
    }) = parent
        .call(Method::ConversationContentRead {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            content_ref: content_ref.clone(),
            offset: 0,
            max_bytes: 4096,
        })
        .await
    else {
        panic!("live ConversationContentRead");
    };
    assert_eq!(live_content.content_ref, content_ref);
    assert_ne!(live_content.data_base64, "");

    gate.release();
    tokio::time::timeout(LIVENESS, async {
        loop {
            let snapshot = parent.snapshot().await;
            if snapshot.agents.iter().any(|agent| {
                agent.agent_id == live_agent.agent_id
                    && agent.activation_state == rustx::runtime::subagent::SubagentState::Succeeded
                    && agent.state == rustx::runtime::subagent::AgentState::Inactive
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("child settles and exits to Inactive");

    let Ok(MethodResult::DomainPage {
        page: post_exit_detail,
    }) = parent
        .call(Method::AgentTraceDetail {
            target: parent.target(),
            agent_id: live_agent.agent_id.clone(),
            record_id: request_record.id.clone(),
        })
        .await
    else {
        panic!("post-exit AgentTraceDetail");
    };
    assert_eq!(
        post_exit_detail.read_cut.activation_id.as_ref(),
        Some(&live_agent.activation_id)
    );
    assert_eq!(post_exit_detail.total, 1);

    for domain in [
        "trace.records".to_owned(),
        prompt_domain.clone(),
        tools_domain,
        messages_domain,
    ] {
        let Ok(MethodResult::CheckpointPage { page }) = parent
            .call(Method::ConversationCheckpointPage {
                target: parent.target(),
                agent_id: Some(live_agent.agent_id.clone()),
                cut: live_cut.clone(),
                domain: domain.clone(),
                offset: 0,
                limit: 32,
            })
            .await
        else {
            panic!("post-exit ConversationCheckpointPage with live cut for {domain}");
        };
        assert_eq!(page.read_cut, live_cut);
    }

    let Ok(MethodResult::CheckpointValueChunk {
        chunk: post_exit_chunk,
    }) = parent
        .call(Method::ConversationCheckpointValueRead {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            cut: live_cut.clone(),
            domain: prompt_domain.clone(),
            item_offset: 0,
            path: Vec::new(),
            offset: 0,
            max_bytes: 4096,
        })
        .await
    else {
        panic!("post-exit ConversationCheckpointValueRead with live cut");
    };
    assert_eq!(post_exit_chunk.cut, live_cut);
    assert_eq!(post_exit_chunk.bytes_base64, live_chunk.bytes_base64);

    let Ok(MethodResult::WorkflowTraceNode { node: None }) = parent
        .call(Method::ConversationWorkflowTraceNode {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            cut: live_cut.clone(),
            instance: child_workflow_instance,
        })
        .await
    else {
        panic!("post-exit ConversationWorkflowTraceNode with live cut");
    };

    let Ok(MethodResult::ContentChunk {
        chunk: post_exit_content,
    }) = parent
        .call(Method::ConversationContentRead {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            content_ref: content_ref.clone(),
            offset: 0,
            max_bytes: 4096,
        })
        .await
    else {
        panic!("post-exit ConversationContentRead");
    };
    assert_eq!(post_exit_content.content_ref, content_ref);
    assert_eq!(post_exit_content.data_base64, live_content.data_base64);

    let mut future_mutation = live_cut.clone();
    future_mutation
        .source_cut
        .as_mut()
        .unwrap()
        .read
        .mutation_revision += 100;
    let rejected = parent
        .call(Method::ConversationCheckpointPage {
            target: parent.target(),
            agent_id: Some(live_agent.agent_id.clone()),
            cut: future_mutation,
            domain: prompt_domain,
            offset: 0,
            limit: 32,
        })
        .await;
    assert!(
        matches!(
            rejected,
            Err(ref failure) if failure.error.data == Some(ErrorData::ReadCutExpired)
        ),
        "future mutation_revision on child cut must fail with ReadCutExpired: {rejected:?}"
    );

    parent.shutdown().await;
}

#[path = "continuation.rs"]
mod continuation;

#[path = "shared_native_tools.rs"]
mod shared_native_tools;
