use super::*;
use crate::local_runtime::{
    composition::LocalRuntimeDependencies,
    configuration::{UserConfigManager, UserConfigSources},
    session::{LineageSide, deletion::SessionDeleteResult},
    session_controller::SessionController,
    session_inputs::{SessionConfigContent, SessionResources},
    session_runtime_manager::{RuntimeResidencyPolicy, SessionRuntimeManager},
};
use crate::runtime::subagent::SubagentName;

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

fn manager(root: &std::path::Path) -> SessionRuntimeManager {
    let home = root.join("home");
    let runtime_root = root.join("runtime");
    fs::create_dir_all(home.join("rustx")).unwrap();
    let config_path = home.join("rustx/rustx.toml");
    fs::write(
        &config_path,
        r#"[providers.local]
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
    SessionRuntimeManager::new(
        SessionController::open(&runtime_root).unwrap(),
        UserConfigManager::new(UserConfigSources {
            home_directory: home,
            config_path,
            runtime_root,
        })
        .unwrap(),
        crate::credentials::CredentialSnapshot::default(),
        LocalRuntimeDependencies::default(),
        RuntimeResidencyPolicy {
            max_resident_runtimes: None,
            idle_grace: std::time::Duration::from_secs(300),
        },
    )
    .unwrap()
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
                "[agent]\nagents=['reviewer']\n".into(),
            )),
            session_resources: Some(SessionResources {
                agents: [(
                    SubagentName::parse("reviewer").unwrap(),
                    "description='Review'\ninstructions='Review changes'\nskills=[]\n".into(),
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
