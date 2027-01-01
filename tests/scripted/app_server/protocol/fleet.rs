mod board;
use super::*;
use crate::app_server::session_deletion::SessionDeletionResult as Deletion;
use crate::local_runtime::fleet::{FleetAction, FleetCommand, FleetOutcome};

async fn command(client: &AppServerConnection, id: &str, action: FleetAction) -> FleetOutcome {
    let MethodResult::FleetCommand { outcome } = call(
        client,
        51,
        Method::FleetCommand {
            command: FleetCommand {
                command_id: id.into(),
                action,
            },
        },
    )
    .await
    else {
        panic!("expected Fleet receipt")
    };
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_binding_survives_detach_and_invalidates_another_clients_deletion_preview() {
    bounded(async {
        let f = Fixture::new().await;
        let a = AppServerConnection::new(f.host.clone());
        let b = AppServerConnection::new(f.host.clone());
        initialize(&a).await;
        initialize(&b).await;
        let root = &f.sessions[0];
        let session_id = root.id.clone();
        let MethodResult::Deletion { result: Deletion::Preview { preview } } =
            call(&b, 1, Method::SessionDeletePreview { session_id: session_id.clone() }).await
        else { panic!("expected preview") };
        let create = FleetAction::Create { name: "Team".into(), max_active_members: 2 };
        let receipt = command(&a, "create", create.clone()).await;
        assert_eq!(command(&b, "create", create).await, receipt);
        let fleet_id = receipt.fleet_id;
        let target = attach(&b, &f, 0).await;
        for (id, session) in ["first", "second"].into_iter().zip(&f.sessions) {
            command(&a, id, FleetAction::Join {
                fleet_id: fleet_id.clone(),
                session_id: session.id.clone(),
                conversation_id: session.active_conversation_id.clone(),
            }).await;
        }
        let MethodResult::Fleets { fleets, next: None } = call(&b, 2, Method::FleetList { after: None }).await else { panic!("expected roster") };
        assert_eq!(fleets[0].members.len(), 2);
        // A bound session rejects the switch before unload. Both clients keep this route.
        assert_eq!(
            rejected(&b, Method::SessionSwitchNode { target: target.clone(), node_id: root.active_node.clone() }).await,
            ErrorData::InvalidState
        );
        assert_eq!(
            rejected(&b, Method::ThreadArchive { thread_id: target.conversation_id.clone() }).await,
            ErrorData::OperationFailed
        );
        call(&b, 3, Method::SessionCheckpoint { target: target.clone(), trace_records: vec![] }).await;
        call(&b, 4, Method::SessionDetach { target: target.clone() }).await;
        f.manager.unload(&target.conversation_id).await.unwrap();
        assert!(matches!(call(&b, 7, Method::SessionDelete {
            session_id: session_id.clone(), expected_target_revision: preview.target_revision,
        }).await, MethodResult::Deletion { result: Deletion::Blocked { .. } }));
        let reloaded = attach(&b, &f, 0).await;
        assert_eq!(reloaded.conversation_id, target.conversation_id);
        assert_ne!(reloaded.runtime_incarnation, target.runtime_incarnation);
        command(&a, "disband", FleetAction::Disband { fleet_id, expected_revision: fleets[0].revision.clone() }).await;
        assert!(matches!(call(&b, 5, Method::FleetList { after: None }).await, MethodResult::Fleets { fleets, next: None } if fleets.is_empty()));
        call(&b, 6, Method::SessionCheckpoint { target: reloaded, trace_records: vec![] }).await;
        for session in &f.sessions[..2] {
            let current = f.manager.session_controller().read_session(&session.id).await.unwrap();
            assert_eq!(current.active_conversation_id, session.active_conversation_id);
        }
        f.close().await;
    }).await;
}
