use crate::launch_fixture::LaunchFixture;

use std::sync::Arc;

use crate::common::provider_emulator::ProviderEmulator;
use rustx::local_runtime::composition::{
    HeadlessSessionDriver, LocalRuntimeDependencies, LocalSessionDriver,
};
use rustx::model::catalog::MapCredentialEnvironment;
use rustx::model::session::SessionModelView;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::UserContentBlock;

const CREDENTIAL_VARIABLE: &str = "RUSTX_CONFORMANCE_KEY";
const CREDENTIAL_VALUE: &str = "conformance-secret";
const CHAT_MODEL: &str = "chat-model";

const MODELS_TOML: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "https://local.fixture.invalid/v1"
api_key = "$RUSTX_CONFORMANCE_KEY"

[models."local/composed-model"]
provider = "local"
id = "composed-model"
context_window = 128000
max_output_tokens = 4096
request_params = '{"temperature":0.3}'

[models."local/composed-model".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/composed-model".compat]
chat_reasoning_replay = "omit"
"#;

const RUNTIME_CONFIG_TOML: &str = r#"agent_id = "agent-lifecycle"


[environment]
RUSTX_FIXTURE = "1"


[agent]
[agent.model]
model = "local/composed-model"
"#;

fn startup(root: &std::path::Path, models: &str, config: &str) -> LaunchFixture {
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let config_path = root.join("rustx.toml");
    crate::launch_fixture::write_document(&config_path, &format!("{config}\n{models}"));
    LaunchFixture {
        config: config_path,
        startup_session: rustx::local_runtime::StartupSession::Empty,
        workspace,
        runtime_root: root.join("private"),
    }
}

fn dependencies() -> LocalRuntimeDependencies {
    LocalRuntimeDependencies {
        credentials: Some(Arc::new(MapCredentialEnvironment::new([(
            CREDENTIAL_VARIABLE.to_owned(),
            CREDENTIAL_VALUE.to_owned(),
        )]))),
        ..LocalRuntimeDependencies::default()
    }
}

fn submit_content(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: text.to_owned(),
    })]
}

struct SemanticProjection {
    conversation_id: String,
    agent_id: String,
    model: SessionModelView,
    workspace_root: std::path::PathBuf,
    artifacts_root: std::path::PathBuf,
    mailbox_conversation: String,
    background_conversation: String,
    capability_revision: u64,
}

fn semantic_projection(
    conversation_id: &rustx::runtime::identity::ConversationId,
    agent_id: &rustx::runtime::identity::AgentId,
    model: SessionModelView,
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
    capability: &rustx::capabilities::CapabilityCoordinator,
) -> SemanticProjection {
    SemanticProjection {
        conversation_id: conversation_id.as_str().to_owned(),
        agent_id: agent_id.as_str().to_owned(),
        model,
        workspace_root: tool_runtime.workspace().root().to_path_buf(),
        artifacts_root: tool_runtime.artifacts().root().to_path_buf(),
        mailbox_conversation: tool_runtime.mailbox().conversation_id().as_str().to_owned(),
        background_conversation: tool_runtime
            .background()
            .conversation_id()
            .as_str()
            .to_owned(),
        capability_revision: capability.current_snapshot().revision().get(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interactive_and_headless_share_one_semantic_composition() {
    let root = tempfile::tempdir().expect("temp root");
    let paths = startup(root.path(), MODELS_TOML, RUNTIME_CONFIG_TOML);
    let dependencies = dependencies();

    let interactive_paths = paths.resolve();
    let interactive_projection = tokio::task::spawn_blocking(move || {
        let executor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let projection = executor.block_on(async {
            let interactive =
                LocalSessionDriver::compose(&interactive_paths, &self::dependencies())
                    .await
                    .expect("the interactive composition succeeds");
            assert!(interactive.runtime().is_activated());

            let projection = semantic_projection(
                interactive.runtime().conversation_id(),
                interactive.runtime().agent_id(),
                interactive.runtime().model_view(),
                interactive.tool_runtime(),
                interactive.capability(),
            );
            assert!(
                interactive.tool_runtime().is_session_view_bound(),
                "the interactive runtime bound its session view"
            );
            let attachment = interactive.host().attach().expect("attach");

            interactive.shutdown().await.unwrap();
            drop(attachment);
            drop(interactive);
            projection
        });
        drop(executor);
        projection
    })
    .await
    .unwrap();
    let headless = HeadlessSessionDriver::compose(&(paths).resolve(), &dependencies)
        .await
        .expect("the headless composition succeeds after the first owner releases storage");
    assert!(headless.runtime().is_activated());
    let headless_projection = semantic_projection(
        headless.runtime().conversation_id(),
        headless.runtime().agent_id(),
        headless.runtime().model_view(),
        headless.tool_runtime(),
        headless.capability(),
    );
    assert_ne!(
        interactive_projection.conversation_id, headless_projection.conversation_id,
        "independent cold launches allocate independent Conversation lineages"
    );
    assert_eq!(
        interactive_projection.agent_id,
        headless_projection.agent_id
    );
    assert_eq!(
        interactive_projection.model, headless_projection.model,
        "the session model configuration resolves identically"
    );
    assert_eq!(
        interactive_projection.workspace_root, headless_projection.workspace_root,
        "the workspace boundary is the same"
    );
    assert_ne!(
        interactive_projection.artifacts_root, headless_projection.artifacts_root,
        "each Conversation owns its artifact boundary"
    );
    assert_ne!(
        interactive_projection.mailbox_conversation, headless_projection.mailbox_conversation,
        "each canonical mailbox belongs to its own Conversation"
    );
    assert_ne!(
        interactive_projection.background_conversation, headless_projection.background_conversation,
        "each background registry belongs to its own Conversation"
    );
    assert_eq!(
        interactive_projection.capability_revision, headless_projection.capability_revision,
        "the committed startup capability revision is the same"
    );

    assert!(
        !headless.tool_runtime().is_session_view_bound(),
        "no session view host was ever constructed for the headless runtime"
    );
    assert!(
        !headless.capability().is_session_view_bound(),
        "the headless runtime claimed no session view capability binding"
    );
}

fn emulator_models_json(emulator: &ProviderEmulator) -> String {
    toml::to_string_pretty(&serde_json::json!({
        "providers": { "emulator": {"protocol":"openai_chat_completions","base_url": emulator.openai_base_url(), "api_key": format!("${CREDENTIAL_VARIABLE}")} },
        "models": { format!("emulator/{CHAT_MODEL}"): {
            "provider": "emulator", "id": CHAT_MODEL, "context_window": 128_000, "max_output_tokens": 1024,
            "capabilities": {"input_modalities": ["text"], "output_modalities": ["text"]},
            "compat": {"chat_reasoning_replay": "omit"}
        } }
    })).unwrap()
}

fn emulator_session_json() -> String {
    toml::to_string_pretty(&serde_json::json!({"agent_id": "agent-headless", "agent": {"model": {"model": format!("emulator/{CHAT_MODEL}")}, "context": {"time": {"enabled": true}}}}))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn headless_production_turn_runs_without_any_client_host() {
    let Some(emulator) = ProviderEmulator::start("openai_chat_streamed_turn").await else {
        return;
    };
    let root = tempfile::tempdir().expect("temp root");
    let paths = startup(
        root.path(),
        &emulator_models_json(&emulator),
        &emulator_session_json(),
    );
    let runtime = HeadlessSessionDriver::compose(&(paths).resolve(), &dependencies())
        .await
        .expect("the headless composition succeeds");
    assert!(
        !runtime.tool_runtime().is_session_view_bound(),
        "the headless runtime has no session view host"
    );

    let settled = runtime.runtime().settlement_signal().notified();
    tokio::pin!(settled);
    settled.as_mut().enable();
    runtime
        .runtime()
        .submit_inbound(submit_content("conformance: turn one"))
        .await
        .expect("inbound accepted");

    settled.await;

    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 1, "exactly one provider request");
    assert_eq!(
        requests[0]["model"],
        serde_json::json!(CHAT_MODEL),
        "the real resolved binding drove the request"
    );
    assert_eq!(
        crate::common::request_snapshots(&runtime.runtime().request_history()).len(),
        1,
        "the settled attempt retained its request facts"
    );
    emulator.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interactive_production_turn_still_builds_over_the_same_composition() {
    let Some(emulator) = ProviderEmulator::start("openai_chat_streamed_turn").await else {
        return;
    };
    let root = tempfile::tempdir().expect("temp root");
    let paths = startup(
        root.path(),
        &emulator_models_json(&emulator),
        &emulator_session_json(),
    );
    let runtime = LocalSessionDriver::compose(&(paths).resolve(), &dependencies())
        .await
        .expect("the interactive composition succeeds");
    assert!(
        runtime.tool_runtime().is_session_view_bound(),
        "the interactive runtime bound its session view"
    );
    assert!(runtime.runtime().is_activated());

    let attachment = runtime.host().attach().expect("attach");
    let cursor = {
        let checkpoint = runtime.host().checkpoint().expect("bounded checkpoint");
        assert!(
            checkpoint.snapshot.attempt.is_none(),
            "no attempt precedes the cut"
        );
        checkpoint.cursor
    };
    let subscription = attachment.subscribe_view(cursor).expect("subscribe");
    runtime
        .host()
        .submit_inbound(submit_content("conformance: turn one"))
        .await
        .expect("inbound accepted");
    let mut settled = false;
    while let rustx::session_view::host::ViewDelivery::View {
        view: published, ..
    }
    | rustx::session_view::host::ViewDelivery::Delta {
        view: published, ..
    } =
        tokio::time::timeout(std::time::Duration::from_secs(30), subscription.next())
            .await
            .expect("the observation stream stays open")
    {
        if published.snapshot.attempt.as_ref().is_some_and(|attempt| {
            matches!(
                attempt.phase,
                rustx::session_view::ViewAttemptPhase::Settled { .. }
            )
        }) {
            settled = true;
            break;
        }
    }
    assert!(settled, "the interactive turn settled through the host");
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 1);
    emulator.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn active_session_a_executes_while_historical_b_preflight_retains_authority() {
    use rustx::local_runtime::session_deletion::DeletionTargetSnapshot;

    use rustx_session::Session;
    let Some(emulator) = ProviderEmulator::start("openai_chat_streamed_turn").await else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let paths = startup(
        root.path(),
        &emulator_models_json(&emulator),
        &emulator_session_json(),
    );
    std::fs::create_dir_all(root.path().join("canonical-product")).unwrap();
    std::os::unix::fs::symlink(root.path().join("canonical-product"), &paths.runtime_root).unwrap();
    let sessions = |root: &std::path::Path| {
        rustx::local_runtime::SessionCatalog::open_existing(root)
            .unwrap()
            .unwrap()
            .persisted_session_ids()
    };
    let historical = paths.clone().compose(&dependencies()).await.unwrap();
    let b_conversation = historical.runtime().conversation_id().clone();
    let b = sessions(&paths.runtime_root)[0].clone();
    let database = paths
        .runtime_root
        .join("sessions")
        .join(b.as_str())
        .join("store.sqlite");
    let store = Session::open(b_conversation.clone(), &database).unwrap();
    store
        .append_canonical(&rustx_transcript::message::types::MessageBlock::User(
            rustx_transcript::message::types::UserMessageBlock {
                id: rustx::runtime::identity::MessageId::new("historical-user"),
                content: submit_content("historical work"),
                source: rustx_transcript::message::types::UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            },
        ))
        .unwrap();
    drop(store);
    historical.shutdown().await.unwrap();
    drop(historical);
    let product = paths.clone().compose(&dependencies()).await.unwrap();
    let a = sessions(&paths.runtime_root)
        .into_iter()
        .find(|id| *id != b)
        .expect("an independent Session A");
    let endpoint = product.host().attach().unwrap();
    let live_target = DeletionTargetSnapshot::inspect(&paths.runtime_root, &a).unwrap();
    assert!(
        rustx::local_runtime::session_deletion::DeletionExclusion::acquire(
            &paths.runtime_root,
            &live_target
        )
        .is_err(),
        "inspection permits a live target, but destructive exclusion still requires retirement"
    );
    drop(live_target);
    let preflight = DeletionTargetSnapshot::inspect(&paths.runtime_root, &b).unwrap();
    assert_eq!(preflight.conversations().len(), 1);
    assert_eq!(preflight.conversations()[0].conversation_id, b_conversation);
    let revision = *preflight.ownership_revision();
    assert!(product.runtime().is_activated());
    let settled = product.runtime().settlement_signal().notified();
    tokio::pin!(settled);
    settled.as_mut().enable();
    let submitted = endpoint
        .submit_inbound(submit_content("conformance: turn one"))
        .await;
    assert!(submitted.is_ok());
    settled.await;
    assert_eq!(emulator.requests().await.len(), 1);
    assert_eq!(
        crate::common::request_snapshots(&product.runtime().request_history()).len(),
        1
    );
    assert!(
        product.runtime().is_activated(),
        "no switch or restart occurred"
    );
    drop(preflight);
    assert_eq!(
        DeletionTargetSnapshot::inspect(&paths.runtime_root, &b)
            .unwrap()
            .ownership_revision(),
        &revision,
        "A's user/model/assistant activity does not change B ownership"
    );
    assert!(
        database.exists(),
        "read-only native inspection preserves the Session"
    );
    assert_eq!(emulator.requests().await.len(), 1);
    assert!(product.runtime().is_activated());
    product.shutdown().await.unwrap();
    emulator.finish().await;
}
