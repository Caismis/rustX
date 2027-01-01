use super::*;
use crate::local_runtime::environment::workspaces::WorkspaceRegistration;
use crate::local_runtime::fleet::{FleetAuthority, spawn::SpawnResult};
use std::slice::from_ref;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod peers;
mod recursive;

async fn create(
    manager: &SessionRuntimeManager,
    operation: Uuid,
) -> io::Result<crate::local_runtime::environment::workspaces::WorkspaceRegistration> {
    manager
        .create_managed_workspace(
            None,
            "owner".into(),
            operation,
            None,
            "Independent".into(),
            None,
            None,
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_workspace_recovers_process_exit() {
    let operation = Uuid::from_u128(123);
    let open = |root: &Path| {
        let home = root.join("home");
        let runtime = root.join("runtime");
        std::fs::create_dir_all(home.join("rustx")).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        workspace_manager(SessionController::open(&runtime).unwrap(), home, runtime)
    };
    if let Some(root) = std::env::var_os("RUSTX_TEST_WORKSPACE_ROOT") {
        let manager = open(Path::new(&root));
        create(&manager, operation).await.unwrap();
        panic!("creation checkpoint was not reached");
    }

    for phase in ["reserved", "staged", "published", "registered"] {
        let root = tempfile::tempdir().unwrap();
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("managed_workspace_recovers_process_exit")
            .env("RUSTX_TEST_WORKSPACE_ROOT", root.path())
            .env("RUSTX_TEST_EXIT_WORKSPACE_PHASE", phase)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(79), "{phase}");
        let manager = open(root.path());
        let (left, right) = tokio::join!(create(&manager, operation), create(&manager, operation));
        let row = left.unwrap();
        assert_eq!(row.id, right.unwrap().id);
        assert_eq!(
            manager
                .lookup_workspace_creation("owner", operation)
                .unwrap()
                .unwrap()
                .id,
            row.id
        );
        assert!(
            manager
                .lookup_workspace_creation("other", operation)
                .unwrap()
                .is_none()
        );
        assert!(
            manager
                .create_managed_workspace(
                    None,
                    "owner".into(),
                    operation,
                    None,
                    "Changed".into(),
                    None,
                    None
                )
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(row.path.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
        assert_eq!(manager.list_workspaces().unwrap().len(), 1);
        manager.delete_managed_workspace(row.id).await.unwrap();
        assert!(!row.path.exists());
        assert!(create(&manager, operation).await.is_err());
        assert_eq!(
            manager
                .lookup_workspace_creation("owner", operation)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        manager.shutdown_workspace_machine().await.unwrap();
    }
}

const REVIEW_FILE: &str = ".agents/workflows/review.yaml";
const REVIEW_DOCUMENT: &str = r"description: Review an external change.
block:
  input: {type: object, properties: {}, additionalProperties: false}
  nodes:
    start: {type: start}
    changes:
      type: tool
      selector: {origin: source, source_id: git, name: get_pull_request}
      arguments: {type: literal, value: {}}
      result: {type: text}
    review:
      type: agent
      profile: reviewer
      task: [{type: reference, path: [changes, text]}]
      output: {type: text}
    done: {type: return, outputs: []}
  edges: [{from: start, to: changes}, {from: changes, to: review}, {from: review, to: done}]
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_workspace_template_reports_only_missing_setup() {
    let (root, manager, _) = fixture(0).await;
    let path = root.path().join("workspace");
    std::fs::create_dir_all(path.join(".agents/workflows")).unwrap();
    std::fs::write(path.join(REVIEW_FILE), REVIEW_DOCUMENT).unwrap();
    manager.seed_workspaces(from_ref(&path)).await.unwrap();
    let source = manager.list_workspaces().unwrap().pop().unwrap();
    let preview = manager.inspect_workspace_template(source.id).await.unwrap();
    let missing = manager
        .template_workflow_setup(source.id, &preview.files)
        .await;
    assert!(
        missing
            .iter()
            .any(|line| line.contains("changes.selector") && line.contains("git")),
        "{missing:?}"
    );
    assert!(
        missing
            .iter()
            .any(|line| line.contains("review.profile") && line.contains("reviewer")),
        "{missing:?}"
    );
    let mcp = path.join(".agents/mcp.toml");
    std::fs::write(&mcp, "[mcp_servers.git]\nurl = 'http://127.0.0.1:9/mcp'\n").unwrap();
    let cold = manager.inspect_workspace_template(source.id).await.unwrap();
    let missing = manager
        .template_workflow_setup(source.id, &cold.files)
        .await;
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("review.profile"), "{missing:?}");
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_workspace_template_and_session_admission() {
    let (root, manager, _) = fixture(0).await;
    let path = root.path().join("workspace");
    std::fs::write(path.join("AGENTS.md"), "independent").unwrap();
    std::fs::write(path.join("project"), "do not copy").unwrap();
    std::fs::create_dir_all(path.join(".agents/workflows")).unwrap();
    std::fs::write(path.join(REVIEW_FILE), REVIEW_DOCUMENT).unwrap();
    manager.seed_workspaces(from_ref(&path)).await.unwrap();
    let source = manager.list_workspaces().unwrap().pop().unwrap();
    assert!(source.template_eligible);
    assert!(manager.delete_managed_workspace(source.id).await.is_err());
    let preview = manager.inspect_workspace_template(source.id).await.unwrap();
    let revision = preview.digest;
    let parent = root.path().join("copies");
    std::fs::create_dir(&parent).unwrap();
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(&parent, &alias).unwrap();
    let listed = manager
        .browse_workspace_directory(alias.clone(), None, None, CancellationToken::new())
        .await
        .unwrap();
    let selected = rustx_execution_protocol::machine::ResolvedDirectory {
        path: listed.path,
        identity: listed.identity,
    };
    let derive = || {
        manager.create_managed_workspace(
            Some(selected.clone()),
            "owner".into(),
            Uuid::now_v7(),
            Some(source.id),
            "derived".into(),
            Some(revision.clone()),
            None,
        )
    };
    let first = derive().await.unwrap();
    let second = derive().await.unwrap();
    assert_ne!(first.id, second.id);
    assert!(first.path.starts_with(&parent) && second.path.starts_with(&parent));
    std::fs::write(path.join("AGENTS.md"), "revised source").unwrap();
    assert!(derive().await.is_err());
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 2);
    std::fs::remove_file(&alias).unwrap();
    std::fs::create_dir(&alias).unwrap();
    assert_eq!(
        derive().await.unwrap_err().to_string(),
        "Destination changed. Choose the folder again."
    );
    assert_eq!(std::fs::read_dir(&alias).unwrap().count(), 0);
    assert!(!first.template_eligible);
    assert!(
        manager
            .set_workspace_eligibility(first.id, true, None)
            .await
            .is_err()
    );
    assert!(
        manager
            .set_workspace_eligibility(first.id, true, Some(revision.clone()))
            .await
            .unwrap()
            .template_eligible
    );
    manager.remove_workspace(source.id).await.unwrap();
    std::fs::remove_dir_all(path).unwrap();
    for row in [&first, &second] {
        assert_eq!(
            std::fs::read_to_string(row.path.join("AGENTS.md")).unwrap(),
            "independent"
        );
        assert!(!row.path.join("project").exists());
        assert_eq!(
            std::fs::read_to_string(row.path.join(REVIEW_FILE)).unwrap(),
            REVIEW_DOCUMENT
        );
    }
    std::fs::write(first.path.join("AGENTS.md"), "first edit").unwrap();
    assert_eq!(
        std::fs::read_to_string(second.path.join("AGENTS.md")).unwrap(),
        "independent"
    );
    assert_session_admission(&manager, &first, &second).await;
    manager.shutdown_workspace_machine().await.unwrap();
}

async fn assert_session_admission(
    manager: &SessionRuntimeManager,
    first: &WorkspaceRegistration,
    second: &WorkspaceRegistration,
) {
    let session = SessionId::generate();
    let Claim::Create(slot) = manager
        .execution
        .claim(&session, first.path.clone())
        .unwrap()
    else {
        panic!("new slot")
    };
    assert_eq!(
        manager
            .delete_managed_workspace(first.id)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    slot.close_admission(None);
    manager.execution.retire_claim(&session, Some(&slot));
    manager.delete_managed_workspace(first.id).await.unwrap();
    let nested = second.path.join("nested");
    std::fs::create_dir(&nested).unwrap();
    manager
        .sessions
        .create_session(SessionPersistentState::from_input(
            &SessionConfigInput::new(nested),
        ))
        .await
        .unwrap();
    assert_eq!(
        manager
            .delete_managed_workspace(second.id)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    manager.remove_workspace(second.id).await.unwrap();
    assert!(second.path.exists());
    manager
        .seed_workspaces(std::slice::from_ref(&second.path))
        .await
        .unwrap();
    let registered = manager.list_workspaces().unwrap().pop().unwrap();
    assert_ne!(registered.id, second.id);
    assert!(registered.operation_id.is_none());
    assert!(
        manager
            .delete_managed_workspace(registered.id)
            .await
            .is_err()
    );
    assert!(second.path.is_dir());
}

fn spawn_manager(root: &Path) -> SessionRuntimeManager {
    let home = root.join("home");
    let runtime = root.join("runtime");
    std::fs::create_dir_all(home.join("rustx")).unwrap();
    std::fs::write(
        home.join("rustx/rustx.toml"),
        r#"approval_mode = "full_access"
[providers.local]
protocol = "openai_responses"
base_url = "http://127.0.0.1:9/v1"
api_key = "test"
[models."local/a"]
provider = "local"
id = "a"
context_window = 128000
max_output_tokens = 8192
[models."local/a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[agent]
description = "Review changes"
[agent.model]
model = "local/a"
"#,
    )
    .unwrap();
    workspace_manager(SessionController::open(&runtime).unwrap(), home, runtime)
}

async fn paused_driver(
    manager: &SessionRuntimeManager,
) -> (CancellationToken, impl Future<Output = ()>) {
    let stop = CancellationToken::new();
    let mut driver = Box::pin(manager.run_fleet_driver(stop.clone()));
    tokio::select! {biased; () = &mut driver => panic!("driver stopped"), () = tokio::task::yield_now() => {}}
    (stop, driver)
}

fn crash_after_spawn_commits(root: &Path) {
    for phase in ["workspace", "session", "binding"] {
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("fleet_spawn_reopens_after_each_commit")
            .env("RUSTX_TEST_SPAWN_ROOT", root)
            .env("RUSTX_TEST_SPAWN_EXIT", phase)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(78), "{phase}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_spawn_reopens_after_each_commit() {
    use crate::local_runtime::{
        fleet,
        session_runtime_manager::{SpawnRequest, SpawnReview},
    };
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess;
    let dir = tempfile::tempdir().unwrap();
    let child = std::env::var_os("RUSTX_TEST_SPAWN_ROOT");
    let root = child.as_deref().map_or(dir.path(), Path::new);
    let workspace = root.join("destination");
    if child.is_none() {
        {
            let manager = spawn_manager(root);
            let (stop, driver) = paused_driver(&manager).await;
            recruit_reader(&manager, root.join("base"), &workspace).await;
            stop.cancel();
            driver.await;
            manager.shutdown_workspace_machine().await.unwrap();
        }
        crash_after_spawn_commits(root);
    }
    let manager = spawn_manager(root);
    let agent = manager.fleet_manager();
    let product = manager.sessions.catalog.lock().await.product.clone();
    let team = fleet::list(&product).unwrap().remove(0);
    let caller = &team.members[1];
    let grant = fleet::authority(&product, &caller.session_id, &caller.conversation_id)
        .unwrap()
        .unwrap();
    if std::env::var("RUSTX_TEST_SPAWN_EXIT").as_deref() == Ok("session") {
        let mut catalog = manager.sessions.catalog.lock().await;
        catalog
            .rename(&caller.session_id, "Renamed creator")
            .unwrap();
    }
    let source = manager.require_registered_workspace(&workspace).unwrap();
    let request: SpawnRequest = serde_json::from_value(serde_json::json!({
        "operation_id":"recruit", "expected_revision":"4", "name":"Reviewer", "brief":"Inspect",
        "workspace":{"kind":"template", "workspace_id":source.id}
    }))
    .unwrap();
    let (stop, driver) = paused_driver(&manager).await;
    match agent
        .review_spawn(&grant, &request, FullAccess)
        .await
        .unwrap()
    {
        SpawnReview::Pending { review, required } => {
            assert!(!required);
            agent
                .spawn(&grant, request, FullAccess, review)
                .await
                .unwrap();
            panic!("missed crash checkpoint")
        }
        SpawnReview::Committed(receipt) => {
            assert!(child.is_none());
            assert_eq!(manager.list_workspaces().unwrap().len(), 3);
            assert_eq!(team.members.len(), 3);
            assert_eq!(team.edges.len(), 4);
            let recruit = &team.members[2];
            assert_eq!(receipt["session_id"], recruit.session_id.as_str());
            let posts = fleet::page(&product, &team.fleet_id, None).unwrap().posts;
            assert_eq!(posts.len(), 2);
            let brief = posts
                .iter()
                .find(|post| post.message_id == receipt["message_id"])
                .unwrap();
            assert_eq!(brief.sender.id(), caller.membership_id);
            assert_eq!(brief.recipients, from_ref(recruit));
            let catalog = manager.sessions.catalog.lock().await;
            let origin = catalog.spawn_origin(&recruit.session_id).unwrap();
            assert_eq!(origin.creator_name, "Reader");
            assert_eq!(origin.creator_session, caller.session_id);
            assert_eq!(origin.creator_id, caller.membership_id);
            assert_eq!(origin.template_id, Some(source.id));
            assert_eq!(
                catalog.lookup_spawn(origin.id),
                Some((recruit.session_id.clone(), recruit.conversation_id.clone()))
            );
        }
    }
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}

async fn recruit_reader(
    manager: &SessionRuntimeManager,
    base: PathBuf,
    destination: &Path,
) -> (FleetAuthority, SpawnResult, SessionId) {
    use crate::local_runtime::{
        fleet::{self, FleetAction, FleetCommand, FleetCreation},
        session_runtime_manager::{SpawnRequest, SpawnReview},
    };
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{
        FullAccess, Plan,
    };
    use serde_json::json;
    std::fs::create_dir(&base).unwrap();
    std::fs::write(base.join("rustx.toml"), "approval_mode = 'plan'\n").unwrap();
    std::fs::create_dir(destination).unwrap();
    std::fs::write(
        destination.join("rustx.toml"),
        "approval_mode = \"full_access\"\n",
    )
    .unwrap();
    std::fs::write(destination.join("AGENTS.md"), "original").unwrap();
    manager
        .seed_workspaces(&[base.clone(), destination.to_owned()])
        .await
        .unwrap();
    let source = manager.require_registered_workspace(destination).unwrap();
    let creator = manager
        .create_session(SessionPersistentState::from_input(
            &SessionConfigInput::new(base),
        ))
        .await
        .unwrap()
        .session;
    let agent = manager.fleet_manager();
    let root = manager.sessions.catalog.lock().await.product.clone();
    let team = || fleet::list(&root).unwrap().remove(0);
    let created = agent
        .create(
            &creator.id,
            &creator.active_conversation_id,
            "create",
            FleetCreation {
                name: "Reviewers".into(),
                max_active_members: 3,
            },
        )
        .await
        .unwrap();
    manager
        .fleet_command(FleetCommand {
            command_id: Uuid::now_v7().to_string(),
            action: FleetAction::Start {
                fleet_id: created.fleet_id,
                expected_revision: team().revision,
            },
        })
        .await
        .unwrap();
    let grant = fleet::authority(&root, &creator.id, &creator.active_conversation_id)
        .unwrap()
        .unwrap();

    let existing: SpawnRequest = serde_json::from_value(json!({
        "operation_id":"existing", "expected_revision":team().revision,
        "name":"Reader", "brief":"Read the project",
        "workspace":{"kind":"existing", "workspace_id":source.id}
    }))
    .unwrap();
    let SpawnReview::Pending { review, required } =
        agent.review_spawn(&grant, &existing, Plan).await.unwrap()
    else {
        panic!("new existing workspace request")
    };
    assert!(required);
    assert_eq!(review["target_mode"], json!(FullAccess));
    let reader: SpawnResult =
        serde_json::from_value(agent.spawn(&grant, existing, Plan, review).await.unwrap()).unwrap();
    {
        let catalog = manager.sessions.catalog.lock().await;
        assert_eq!(catalog.workspace_id(&reader.session_id), Some(source.id));
        assert_eq!(
            catalog
                .spawn_origin(&reader.session_id)
                .unwrap()
                .template_id,
            None
        );
        assert!(
            catalog
                .schedule_settings(&reader.session_id)
                .unwrap()
                .0
                .session_config
                .is_none()
        );
    }

    (grant, reader, creator.id)
}

fn spawn_workspaces(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let base = dir.join("base");
    let destination = dir.join("destination");
    (base, destination)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_board_freezes_catalog_labels_before_rename_and_departure() {
    use crate::local_runtime::fleet::{self, BoardTarget, FleetAction, FleetCommand};
    let dir = tempfile::tempdir().unwrap();
    let manager = spawn_manager(dir.path());
    let stop = tokio_util::sync::CancellationToken::new();
    let driver = manager.run_fleet_driver(stop.clone());
    tokio::pin!(driver);
    tokio::select! {biased; () = &mut driver => panic!("driver stopped"), () = tokio::task::yield_now() => {}}
    let (base, destination) = spawn_workspaces(dir.path());
    let (grant, reader, creator) = recruit_reader(&manager, base, &destination).await;
    let root = manager.sessions.catalog.lock().await.product.clone();
    let private = "private-human-message-43857";
    {
        let mut catalog = manager.sessions.catalog.lock().await;
        assert!(catalog.publish_display_preview(&creator, private).unwrap());
        let summary = catalog.summary(&creator).unwrap();
        assert!(summary.name.is_none() && summary.generated_title.is_none());
        assert_eq!(summary.preview.as_deref(), Some(private));
    }
    manager
        .sessions
        .catalog
        .lock()
        .await
        .rename(&reader.session_id, "Reviewer")
        .unwrap();
    manager
        .fleet_command(FleetCommand {
            command_id: "after-rename".into(),
            action: FleetAction::Post {
                fleet_id: grant.fleet.clone(),
                run_id: grant.run.clone(),
                body: "Review now".into(),
                files: vec![],
                target: BoardTarget::All,
            },
        })
        .await
        .unwrap();
    let reader_grant = fleet::authority(&root, &reader.session_id, &reader.conversation_id)
        .unwrap()
        .unwrap();
    let history = fleet::collaborate(
        fleet::FleetContext::without_catalog(&root),
        root.root(),
        &manager.fleet_observer(),
        &reader_grant,
        "read",
        "fleet_board_read",
        serde_json::json!({}),
    )
    .unwrap();
    assert!(!history.to_string().contains(private));
    manager
        .fleet_command(FleetCommand {
            command_id: "remove".into(),
            action: FleetAction::Remove {
                fleet_id: grant.fleet.clone(),
                membership_id: reader.membership_id.clone(),
                expected_revision: fleet::list(&root).unwrap()[0].revision.clone(),
            },
        })
        .await
        .unwrap();
    let posts = fleet::page(&root, &grant.fleet, None).unwrap().posts;
    assert_eq!(
        posts[0].recipient_names[&grant.membership],
        creator.to_string()
    );
    assert!(!serde_json::to_string(&posts).unwrap().contains(private));
    for member in &posts[0].recipients {
        assert!(!posts[0].text(member).contains(private));
    }
    assert_eq!(posts[0].recipient_names[&reader.membership_id], "Reviewer");
    assert_eq!(posts[1].recipient_names[&reader.membership_id], "Reader");
    stop.cancel();
    driver.await;
    manager.shutdown_workspace_machine().await.unwrap();
}

async fn recruit_writer(
    manager: &SessionRuntimeManager,
    grant: &FleetAuthority,
    reader: &SpawnResult,
    destination: &Path,
) -> SpawnResult {
    use crate::local_runtime::{
        fleet::{self, FleetManagement},
        session_runtime_manager::{SpawnRequest, SpawnReview},
    };
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::{Automatic, Plan};
    use serde_json::json;
    let agent = manager.fleet_manager();
    let root = manager.sessions.catalog.lock().await.product.clone();
    let team = || fleet::list(&root).unwrap().remove(0);
    let source = manager.require_registered_workspace(destination).unwrap();
    let instructions = destination.join("AGENTS.md");
    let template: SpawnRequest = serde_json::from_value(json!({
        "operation_id":"template", "expected_revision":team().revision,
        "name":"Writer", "brief":"Write a summary", "approval_mode":Automatic,
        "workspace":{"kind":"template", "workspace_id":source.id},
        "incoming":[reader.membership_id], "outgoing":[reader.membership_id]
    }))
    .unwrap();
    let SpawnReview::Pending { review: stale, .. } =
        agent.review_spawn(grant, &template, Plan).await.unwrap()
    else {
        panic!("new template request")
    };
    std::fs::write(&instructions, "updated").unwrap();
    assert!(
        agent
            .spawn(grant, template.clone(), Plan, stale)
            .await
            .is_err()
    );
    assert_eq!(manager.list_workspaces().unwrap().len(), 2);
    assert_eq!(team().members.len(), 2);
    let SpawnReview::Pending { review, required } =
        agent.review_spawn(grant, &template, Plan).await.unwrap()
    else {
        panic!("changed template needs review")
    };
    assert!(required);
    assert_eq!(review["creator_mode"], json!(Plan));
    assert_eq!(review["target_mode"], json!(Automatic));
    assert_eq!(review["incoming"], json!([reader.membership_id]));
    assert_eq!(review["outgoing"], json!([reader.membership_id]));
    let receipt = agent
        .spawn(grant, template.clone(), Plan, review.clone())
        .await
        .unwrap();
    assert_eq!(
        agent
            .spawn(grant, template.clone(), Plan, review)
            .await
            .unwrap(),
        receipt
    );
    let SpawnReview::Committed(replayed) =
        agent.review_spawn(grant, &template, Plan).await.unwrap()
    else {
        panic!("retry needs no review")
    };
    assert_eq!(replayed, receipt);
    let writer: SpawnResult = serde_json::from_value(receipt).unwrap();
    let bound = team();
    assert_eq!(bound.members.len(), 3);
    for peer in [&grant.membership, &reader.membership_id] {
        assert!(
            bound
                .edges
                .iter()
                .any(|edge| &edge.source == peer && edge.target == writer.membership_id)
        );
        assert!(
            bound
                .edges
                .iter()
                .any(|edge| edge.source == writer.membership_id && &edge.target == peer)
        );
    }
    let recruit = fleet::authority(&root, &writer.session_id, &writer.conversation_id)
        .unwrap()
        .unwrap();
    agent
        .manage(&recruit, "leave", &bound.revision, FleetManagement::Leave)
        .await
        .unwrap();
    assert!(
        fleet::authority(&root, &writer.session_id, &writer.conversation_id)
            .unwrap()
            .is_none()
    );
    writer
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_spawn_reviews_registered_destinations_and_replays_the_bound_recruit() {
    let dir = tempfile::tempdir().unwrap();
    let (base, destination) = spawn_workspaces(dir.path());
    let manager = spawn_manager(dir.path());
    let stop = tokio_util::sync::CancellationToken::new();
    let driver = tokio::spawn({
        let manager = manager.clone();
        let stop = stop.clone();
        async move { manager.run_fleet_driver(stop).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while manager.fleet_delivery.driver.get().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Fleet driver ready");
    let (grant, reader, creator) = recruit_reader(&manager, base, &destination).await;
    let writer = recruit_writer(&manager, &grant, &reader, &destination).await;
    let source = manager.require_registered_workspace(&destination).unwrap();
    stop.cancel();
    driver.await.unwrap();
    let rows = manager.list_workspaces().unwrap();
    assert_eq!(rows.len(), 3);
    {
        let catalog = manager.sessions.catalog.lock().await;
        let id = catalog.workspace_id(&writer.session_id).unwrap();
        assert_ne!(id, source.id);
        let copy = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(
            std::fs::read_to_string(copy.path.join("AGENTS.md")).unwrap(),
            "updated"
        );
        let origin = catalog.spawn_origin(&writer.session_id).unwrap();
        assert_eq!(origin.template_id, Some(source.id));
        assert_eq!(origin.creator_session, creator);
        assert_eq!(origin.creator_id, grant.membership);
        assert_eq!(origin.fleet_id, grant.fleet);
        assert_eq!(copy.operation_id, Some(origin.id));
        assert_eq!(origin.fleet_name, "Reviewers");
        assert_eq!(origin.operation_id, "template");
        assert_eq!(copy.origin.as_ref(), Some(origin));
    }
    manager.shutdown_workspace_machine().await.unwrap();
}
