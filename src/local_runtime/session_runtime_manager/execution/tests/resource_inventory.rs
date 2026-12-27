use super::*;
use crate::local_runtime::{
    fleet::{FleetAction, FleetCommand},
    session_runtime_manager::resources::{ResourceKind, ResourceRow},
};
use uuid::Uuid;

async fn only_session(manager: &SessionRuntimeManager) -> ResourceRow {
    let [row]: [ResourceRow; 1] = manager
        .resource_page(None)
        .await
        .unwrap()
        .items
        .try_into()
        .unwrap();
    assert_eq!(row.kind, ResourceKind::Session);
    row
}

async fn configured_manager() -> (tempfile::TempDir, SessionRuntimeManager) {
    let (root, manager, _) = fixture(0).await;
    std::fs::write(
        root.path().join("home/rustx/rustx.toml"),
        r#"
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
[agent.model]
model = "local/a"
"#,
    )
    .unwrap();
    manager
        .seed_workspaces(&[root.path().join("workspace")])
        .await
        .unwrap();
    (root, manager)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_inventory_keeps_shared_workspace_until_last_cleanup() {
    let (_root, manager) = configured_manager().await;
    let origin = crate::local_runtime::fleet::SpawnOrigin {
        id: Uuid::now_v7(),
        operation_id: "spawn".into(),
        fleet_id: "former".into(),
        fleet_name: "Former Fleet".into(),
        creator_id: "creator".into(),
        creator_name: "Creator".into(),
        creator_session: SessionId::generate(),
        created_at_ms: 42,
        template_id: None,
    };
    let workspace = manager
        .create_managed_workspace(
            None,
            "owner".into(),
            Uuid::now_v7(),
            None,
            "Shared".into(),
            None,
            Some(origin.clone()),
        )
        .await
        .unwrap();
    for _ in 0..2 {
        manager
            .create_session(SessionPersistentState::from_input(
                &SessionConfigInput::new(workspace.path.clone()),
            ))
            .await
            .unwrap();
    }
    let page = manager.resource_page(None).await.unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[2].kind, ResourceKind::Workspace);
    assert_eq!(page.items[2].id, workspace.id.to_string());
    assert_eq!(page.items[2].origin, Some(origin));
    assert!(page.items[2].current_fleet_id.is_none());
    for row in &page.items[..2] {
        assert_eq!(row.kind, ResourceKind::Session);
        assert_eq!(row.workspace_id, Some(workspace.id.to_string()));
        let current = manager.resource_page(None).await.unwrap();
        assert!(current.items.last().unwrap().blocked.is_some());
        assert_eq!(
            manager
                .delete_managed_workspace(workspace.id)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let session = SessionId::parse(&row.id).unwrap();
        assert!(matches!(
            manager
                .cleanup_session(session.clone(), "stale".into())
                .await
                .unwrap(),
            SessionDeleteResult::Stale { .. }
        ));
        assert!(matches!(
            manager
                .cleanup_session(session, row.revision.clone().unwrap())
                .await
                .unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
    }
    let page = manager.resource_page(None).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].blocked.is_none());
    manager
        .delete_managed_workspace(workspace.id)
        .await
        .unwrap();
    assert_eq!(manager.resource_page(None).await.unwrap().items, []);
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test]
async fn resource_inventory_protects_a_pending_execution_claim() {
    let (_root, manager, sessions) = fixture(1).await;
    let session = &sessions[0];
    let preview = only_session(&manager).await;
    let Claim::Create(slot) = manager
        .claim_persisted_execution(session, None)
        .await
        .unwrap()
    else {
        panic!("expected a fresh execution claim");
    };
    assert!(matches!(
        manager
            .cleanup_session(session.clone(), preview.revision.unwrap())
            .await
            .unwrap(),
        SessionDeleteResult::Blocked { .. }
    ));
    assert!(only_session(&manager).await.blocked.is_some());
    assert!(slot.close_admission(None).is_none());
    manager.execution.retire_claim(session, Some(&slot));
    assert!(only_session(&manager).await.revision.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_inventory_protects_a_load_started_after_preview() {
    let (root, manager) = configured_manager().await;
    let created = manager
        .create_session(SessionPersistentState::from_input(
            &SessionConfigInput::new(root.path().join("workspace")),
        ))
        .await
        .unwrap();
    let session = &created.session.id;
    let preview = only_session(&manager).await;
    let endpoint = manager.execution_endpoint(session).unwrap();
    let dispatch = endpoint.data_slots.try_acquire().unwrap();
    assert!(matches!(
        manager
            .cleanup_session(session.clone(), preview.revision.clone().unwrap())
            .await
            .unwrap(),
        SessionDeleteResult::Blocked { .. }
    ));
    assert!(endpoint.dispatch_open());
    drop(dispatch);
    let runtime = manager.load(session, None).await.unwrap();
    let row = only_session(&manager).await;
    assert!(row.blocked.is_some() && row.revision.is_none());
    assert!(matches!(
        manager
            .cleanup_session(session.clone(), preview.revision.unwrap())
            .await
            .unwrap(),
        SessionDeleteResult::Blocked { .. }
    ));
    assert!(manager.sessions.read_session(session).await.is_ok());
    assert!(Arc::ptr_eq(
        &runtime,
        &manager.load(session, None).await.unwrap()
    ));
    manager.unload(runtime.conversation_id()).await.unwrap();
    manager.shutdown_workspace_machine().await.unwrap();
}

#[tokio::test]
async fn resource_inventory_rechecks_membership_after_preview() {
    let (_root, manager, sessions) = fixture(1).await;
    let session = &sessions[0];
    let preview = only_session(&manager).await;
    let command = |action| FleetCommand {
        command_id: Uuid::now_v7().to_string(),
        action,
    };
    let fleet_id = manager
        .fleet_command(command(FleetAction::Create {
            name: "Team".into(),
            max_active_members: 2,
        }))
        .await
        .unwrap()
        .fleet_id;
    let conversation_id = manager
        .sessions
        .read_session(session)
        .await
        .unwrap()
        .active_conversation_id;
    manager
        .fleet_command(command(FleetAction::Join {
            fleet_id: fleet_id.clone(),
            session_id: session.clone(),
            conversation_id,
        }))
        .await
        .unwrap();
    let row = only_session(&manager).await;
    assert_eq!(row.current_fleet_id, Some(fleet_id));
    assert!(row.origin.is_none());
    assert!(row.blocked.is_some() && row.revision.is_none());
    assert!(matches!(
        manager
            .cleanup_session(session.clone(), preview.revision.unwrap())
            .await
            .unwrap(),
        SessionDeleteResult::Blocked { .. }
    ));
    assert!(manager.sessions.read_session(session).await.is_ok());
}

#[tokio::test]
async fn resource_inventory_pages_survive_deleting_the_cursor() {
    let (_root, manager, sessions) = fixture(51).await;
    assert!(
        manager
            .resource_page(Some("session:invalid".into()))
            .await
            .is_err()
    );
    let page = manager.resource_page(None).await.unwrap();
    let last = page.items.last().unwrap();
    assert!(matches!(
        manager
            .cleanup_session(
                SessionId::parse(&last.id).unwrap(),
                last.revision.clone().unwrap()
            )
            .await
            .unwrap(),
        SessionDeleteResult::Deleted { .. }
    ));
    let rest = manager
        .resource_page(Some(page.next.unwrap()))
        .await
        .unwrap();
    assert!(rest.next.is_none());
    let ids: std::collections::HashSet<_> = page
        .items
        .iter()
        .chain(&rest.items)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(page.items.len() + rest.items.len(), sessions.len());
    assert!(sessions.iter().all(|id| ids.contains(id.as_str())));
}
