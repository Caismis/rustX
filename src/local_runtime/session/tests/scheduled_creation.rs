use super::*;
use crate::local_runtime::{
    composition::LocalRuntimeDependencies,
    configuration::{UserConfigManager, UserConfigSources},
    session::{LineageSide, deletion::SessionDeleteResult},
    session_controller::SessionController,
    session_inputs::{SessionConfigContent, SessionResources},
    session_runtime_manager::{RuntimeResidencyPolicy, SessionRuntimeManager},
};
use rustx_events::runtime::subagent::SubagentName;

#[test]
fn scheduled_creation_retries_private_seed_and_reopens_original_root_after_branch() {
    let (directory, mut catalog, _) = open_catalog();
    let id = SessionId::generate();
    assert!(!catalog.schedule_target_retired(&id));
    assert_eq!(catalog.scheduled_root_binding(&id).unwrap(), None);
    let abandoned = catalog.prepare_scheduled_session(&state(), &id).unwrap();
    catalog.arm_write_fault_before_rename();
    let failure = catalog
        .publish_session(&abandoned, SessionNodeOrigin::New)
        .unwrap_err();
    assert!(!failure.committed());
    let mut catalog = reopen_catalog(directory.path());
    let prepared = catalog.prepare_scheduled_session(&state(), &id).unwrap();
    assert_ne!(prepared.conversation_id, abandoned.conversation_id);
    catalog.arm_write_fault_after_rename();
    let failure = catalog
        .publish_session(&prepared, SessionNodeOrigin::New)
        .unwrap_err();
    assert!(failure.committed());
    let mut catalog = reopen_catalog(directory.path());
    let store = store_for(&catalog, &id, &prepared.conversation_id);
    for message in source_history() {
        store.append_canonical(&message).unwrap();
    }
    let source = lineage_at(
        &store,
        &prepared.conversation_id,
        store.load_head().unwrap().revision,
    );
    let (branch, _) = catalog
        .prepare_tree_node(
            &id,
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            LineageSide::Before,
        )
        .unwrap();
    catalog
        .publish_node(
            &id,
            &branch,
            prepared.node_id.clone(),
            SessionNodeOrigin::New,
        )
        .unwrap();
    let catalog = reopen_catalog(directory.path());
    assert_eq!(catalog.snapshot(&id).unwrap().active_node, branch.node_id);
    let binding = catalog.scheduled_root_binding(&id).unwrap().unwrap();
    assert_eq!(binding.session_id, id);
    assert_eq!(binding.node_id, prepared.node_id);
    assert_eq!(binding.conversation_id, prepared.conversation_id);
}

#[test]
fn scheduled_creation_refuses_both_deletion_phases_across_reopen() {
    let (directory, mut catalog, _) = open_catalog();
    let id = first_session(&catalog);
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&id) else {
        panic!("delete preview");
    };
    let cleanup = catalog
        .commit_delete(&id, &preview.target_revision)
        .unwrap()
        .unwrap();
    let assert_retired = || {
        let reopened = reopen_catalog(directory.path());
        assert!(reopened.schedule_target_retired(&id));
        assert!(reopened.schedule_settings(&id).is_err());
        assert!(reopened.scheduled_root_binding(&id).is_err());
        assert!(reopened.prepare_scheduled_session(&state(), &id).is_err());
    };
    assert_retired();
    assert!(matches!(
        catalog.finish_delete(&cleanup.record, cleanup.run()),
        SessionDeleteResult::Deleted { .. }
    ));
    assert_retired();
}

fn user_config(root: &std::path::Path) -> UserConfigManager {
    let home = root.join("home");
    let runtime_root = root.join("runtime");
    fs::create_dir_all(home.join("rustx")).unwrap();
    let config_path = home.join("rustx/rustx.toml");
    fs::write(
        &config_path,
        r#"approval_mode = "full_access"
[providers.local]
protocol = "openai_responses"
base_url = "http://127.0.0.1:9/v1"
api_key = "fixture"
[models."local/a"]
provider = "local"
id = "a"
context_window = 128000
max_output_tokens = 8192
[models."local/a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[agent.model]
model = "local/a"
"#,
    )
    .unwrap();
    UserConfigManager::new(UserConfigSources {
        home_directory: home,
        config_path,
        runtime_root,
    })
    .unwrap()
}

fn manager(root: &std::path::Path) -> SessionRuntimeManager {
    let config = user_config(root);
    SessionRuntimeManager::new(
        SessionController::open(&root.join("runtime")).unwrap(),
        config,
        crate::credentials::CredentialSnapshot::default(),
        LocalRuntimeDependencies::default(),
        RuntimeResidencyPolicy {
            max_resident_runtimes: None,
            idle_grace: std::time::Duration::from_secs(300),
        },
    )
    .unwrap()
}

#[test]
fn spawn_recovers_the_original_root_after_reply_loss_and_deletion() {
    use crate::local_runtime::{fleet::SpawnOrigin, session::SpawnSettings};
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let config = user_config(root);
    let runtime = root.join("runtime");
    let mut catalog = SessionCatalog::create(&runtime, &state()).unwrap();
    let origin = SpawnOrigin {
        id: uuid::Uuid::new_v4(),
        operation_id: "recruit".into(),
        fleet_id: "fleet".into(),
        fleet_name: "Team".into(),
        creator_id: "creator".into(),
        creator_name: "Leader".into(),
        creator_session: first_session(&catalog),
        created_at_ms: 123,
        template_id: None,
    };
    let mut settings = SpawnSettings {
        name: "Reviewer".into(),
        model: None,
        profile: None,
        reasoning: None,
        approval_mode: None,
    };
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let project = workspace.join("rustx.toml");
    let capture = |input: &crate::local_runtime::configuration::SessionConfigInput| {
        config.resolve_session(input).map_err(|e| e.to_string())
    };
    let resolve = |s: &SpawnSettings| s.resolve(&workspace, capture).unwrap().0;
    fs::write(&project, "approval_mode = 'plan'\n").unwrap();
    let baseline = resolve(&settings);
    assert_eq!(baseline.mode, ApprovalMode::Plan);
    let authored = "approval_mode = 'full_access'\n";
    fs::write(&project, authored).unwrap();
    let changed = resolve(&settings);
    assert_eq!(changed.mode, ApprovalMode::FullAccess);
    assert_ne!(baseline.fingerprint, changed.fingerprint);
    let copy = root.join("copy");
    fs::create_dir(&copy).unwrap();
    fs::write(copy.join("rustx.toml"), authored).unwrap();
    assert_eq!(
        settings.resolve(&copy, capture).unwrap().0.fingerprint,
        changed.fingerprint
    );
    settings.approval_mode = Some(ApprovalMode::Automatic);
    assert_eq!(resolve(&settings).mode, ApprovalMode::Automatic);
    settings.profile = Some("unknown-agent".into());
    assert!(settings.resolve(&workspace, capture).is_err());
    settings.profile = None;
    let (_, state, name) = settings.resolve(&workspace, capture).unwrap();
    let publish = |catalog: &mut SessionCatalog| {
        let prepared = catalog
            .prepare_session(&state, &[])
            .unwrap()
            .with_spawn(Box::new(origin.clone()), name.clone());
        catalog.publish_session(&prepared, SessionNodeOrigin::New)
    };
    catalog.arm_write_fault_before_rename();
    assert!(publish(&mut catalog).is_err());
    let mut catalog = reopen_catalog(&runtime);
    assert_eq!(catalog.lookup_spawn(origin.id), None);
    catalog.arm_write_fault_after_rename();
    assert!(publish(&mut catalog).is_err());
    let mut catalog = reopen_catalog(&runtime);
    let ids = catalog.lookup_spawn(origin.id).unwrap();
    let snapshot = catalog.snapshot(&ids.0).unwrap();
    assert_eq!(snapshot.active_conversation_id, ids.1);
    assert_eq!(snapshot.name.as_deref(), Some("Reviewer"));
    assert_eq!(fs::read_to_string(project).unwrap(), authored);
    let (state, _) = catalog.schedule_settings(&ids.0).unwrap();
    assert!(state.session_resources.is_none());
    assert_eq!(
        config
            .resolve_session(&state.input())
            .unwrap()
            .config
            .approval_mode,
        ApprovalMode::Automatic
    );
    let SessionDeleteResult::Preview { preview } = catalog.delete_preview(&ids.0) else {
        panic!("delete preview")
    };
    catalog
        .commit_delete(&ids.0, &preview.target_revision)
        .unwrap()
        .unwrap();
    let catalog = reopen_catalog(&runtime);
    assert_eq!(catalog.lookup_spawn(origin.id), Some(ids.clone()));
    assert_eq!(catalog.spawn_origin(&ids.0), Some(&origin));
    assert!(catalog.snapshot(&ids.0).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_scheduled_creation_keeps_the_captured_client_and_session_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let manager = manager(directory.path());
    let workspace = directory.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let cwd = workspace.canonicalize().unwrap();
    manager
        .seed_workspaces(std::slice::from_ref(&cwd))
        .await
        .unwrap();
    let registration = manager.require_registered_workspace(&cwd).unwrap();
    let source = manager
        .create_session(SessionPersistentState {
            cwd,
            model: None,
            session_config: Some(SessionConfigContent(
                "[agent]\ndescription='Session'\n".into(),
            )),
            session_resources: Some(SessionResources {
                agents: [(
                    SubagentName::parse("reviewer").unwrap(),
                    "---\ndescription: Review\n---\nReview changes\n".into(),
                )]
                .into(),
                ..SessionResources::default()
            }),
        })
        .await
        .unwrap()
        .session;
    let controller = manager.session_controller();
    let (settings, workspace_id) = controller
        .catalog
        .lock()
        .await
        .schedule_settings(&source.id)
        .unwrap();
    assert_eq!(workspace_id, Some(registration.id));
    assert!(settings.model.is_some());
    assert!(settings.session_config.is_some() && settings.session_resources.is_some());
    let SessionDeleteResult::Preview { preview } = controller.delete_preview(&source.id).await
    else {
        panic!("source delete preview");
    };
    assert!(matches!(
        manager
            .delete_session(&source.id, &preview.target_revision)
            .await
            .unwrap(),
        SessionDeleteResult::Deleted { .. }
    ));
    let id = SessionId::generate();
    assert!(
        manager
            .create_scheduled_session(&id, settings.clone(), Some(uuid::Uuid::nil()))
            .await
            .is_err()
    );
    assert!(manager.execution_endpoint(&id).is_err());
    controller
        .catalog
        .lock()
        .await
        .arm_write_fault_after_rename();
    let create = || manager.create_scheduled_session(&id, settings.clone(), workspace_id);
    let (first, concurrent) = tokio::join!(create(), create());
    let binding = first.unwrap();
    assert_eq!(binding, concurrent.unwrap());
    assert_eq!(binding.session_id, id);
    assert_ne!(binding.conversation_id, source.active_conversation_id);
    assert_eq!(
        manager
            .execution_endpoint(&id)
            .unwrap()
            .workspace_registration_id(),
        workspace_id
    );
    let reopened = reopen_catalog(&directory.path().join("runtime"));
    assert_eq!(reopened.persisted_session_ids(), vec![id.clone()]);
    assert!(reopened.schedule_target_retired(&source.id));
    assert_eq!(reopened.scheduled_root_binding(&id).unwrap(), Some(binding));
    assert_eq!(
        reopened.schedule_settings(&id).unwrap(),
        (settings, workspace_id)
    );
    manager.shutdown_workspace_machine().await.unwrap();
}
