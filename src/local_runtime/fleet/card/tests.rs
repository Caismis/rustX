use super::super::{
    Closing, FleetAction, FleetCommand, FleetOutcome, begin_close, execute, execute_prepared, list,
};
use super::*;
use crate::local_runtime::{
    composition::LocalRuntimeDependencies,
    configuration::{UserConfigManager, UserConfigSources},
    session::SessionPersistentState,
    session_controller::SessionController,
    session_runtime_manager::{RuntimeResidencyPolicy, SessionRuntimeManager},
};
use std::{fs, path::Path};

fn command(root: &ProductRoot, action: FleetAction) -> FleetOutcome {
    let command = FleetCommand {
        command_id: uuid::Uuid::now_v7().to_string(),
        action,
    };
    if matches!(command.action, FleetAction::Stop { .. }) {
        let team = list(root).unwrap().remove(0);
        let close = Closing {
            command,
            members: team.members,
            interruptions: vec![],
        };
        assert!(begin_close(root, &close, &team.revision).unwrap());
        return execute_prepared(root, &close.command, || Ok(()), Some(vec![])).unwrap();
    }
    execute(root, &command, || Ok(())).unwrap()
}

fn create(root: &ProductRoot) -> String {
    command(
        root,
        FleetAction::Create {
            name: "team".into(),
            max_active_members: 3,
        },
    )
    .fleet_id
}

fn start_pair(root: &ProductRoot, fleet: &str) -> (FleetAction, FleetAuthority, String) {
    let join = FleetAction::Join {
        fleet_id: fleet.to_owned(),
        session_id: SessionId::generate(),
        conversation_id: ConversationId::generate(),
    };
    let id = command(root, join.clone()).membership_id.unwrap();
    let other = command(
        root,
        FleetAction::Join {
            fleet_id: fleet.to_owned(),
            session_id: SessionId::generate(),
            conversation_id: ConversationId::generate(),
        },
    )
    .membership_id
    .unwrap();
    let run = command(
        root,
        FleetAction::Start {
            fleet_id: fleet.to_owned(),
            expected_revision: list(root).unwrap().remove(0).revision,
        },
    )
    .run_id
    .unwrap();
    let grant = FleetAuthority {
        fleet: fleet.to_owned(),
        membership: id,
        run,
    };
    (join, grant, other)
}

#[test]
fn claims_belong_to_one_membership_and_only_the_user_assigns_duties() {
    let dir = tempfile::tempdir().unwrap();
    let root = ProductRoot::create(dir.path()).unwrap();
    let fleet = create(&root);
    let revision = || list(&root).unwrap().remove(0).revision;
    let (join, grant, other) = start_pair(&root, &fleet);
    let id = grant.membership.clone();
    let call = |viewer: Option<&FleetAuthority>, args: Value| {
        request(
            &root,
            &FleetObserver::default(),
            &fleet,
            viewer,
            serde_json::from_value(args).unwrap(),
        )
    };
    let update = json!({"kind":"update","membership_id":id,"name":"Ada","duties":"Review"});
    assert!(call(Some(&grant), update.clone()).is_err());
    call(None, update).unwrap();
    assert!(
        call(
            Some(&grant),
            json!({"kind":"update","membership_id":other,"supplemental":"Override"})
        )
        .is_err()
    );
    let edit = json!({"kind":"update","membership_id":id,"supplemental":"Testing"});
    call(Some(&grant), edit.clone()).unwrap();
    let me = info(&root, &FleetObserver::default(), &grant).unwrap();
    assert_eq!(me["card"]["name"], "Ada");
    assert_eq!(
        me["card"]["claims"],
        json!({"duties":"Review","supplemental":"Testing"})
    );
    let peers = call(Some(&grant), json!({})).unwrap().peers;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].membership_id, other);
    assert!(!peers[0].can_send && !peers[0].can_receive);
    let page = call(None, json!({"kind":"list","limit":1})).unwrap();
    assert_eq!(page.next.as_ref(), Some(&id));
    assert_eq!(
        call(None, json!({"kind":"list","after":page.next}))
            .unwrap()
            .peers,
        peers
    );
    assert!(call(None, json!({"kind":"list","limit":0})).is_err());
    assert!(
        call(
            None,
            json!({"kind":"update","membership_id":id,"name":"n".repeat(129)})
        )
        .is_err()
    );
    command(
        &root,
        FleetAction::Stop {
            fleet_id: fleet.clone(),
            expected_revision: revision(),
            interrupt: false,
        },
    );
    assert!(call(Some(&grant), edit).is_err());
    let describe = json!({"kind":"describe","membership_id":id});
    let stopped = call(None, describe.clone()).unwrap().peers.remove(0);
    assert_eq!(stopped.claims.supplemental.as_deref(), Some("Testing"));
    assert_eq!(stopped.status, NativeStatus::Unavailable);
    assert!(stopped.effective.is_none());
    command(
        &root,
        FleetAction::Remove {
            fleet_id: fleet.clone(),
            expected_revision: revision(),
            membership_id: id,
        },
    );
    let new_id = command(&root, join).membership_id.unwrap();
    assert!(call(None, describe).is_err());
    let fresh = call(None, json!({"kind":"describe","membership_id":new_id}))
        .unwrap()
        .peers
        .remove(0);
    assert_ne!(fresh.name, "Ada");
    assert_eq!(
        fresh.claims,
        Claims {
            duties: None,
            supplemental: None
        }
    );
}

#[test]
fn only_an_empty_object_can_omit_the_kind() {
    for invalid in [
        json!({"kind":"unknown"}),
        json!({"name":"X"}),
        json!({"kind":"list","name":"X"}),
    ] {
        assert!(serde_json::from_value::<FleetCardRequest>(invalid).is_err());
    }
}

fn manager(path: &Path) -> SessionRuntimeManager {
    let home = path.join("home");
    let runtime_root = path.join("runtime");
    fs::create_dir_all(home.join("rustx")).unwrap();
    let config_path = home.join("rustx/rustx.toml");
    fs::write(
        &config_path,
        r#"[providers.local]
protocol = "openai_responses"
base_url = "http://127.0.0.1:9/v1"
api_key = "private-key"
[models."local/a"]
provider = "local"
id = "a"
context_window = 128000
max_output_tokens = 8192
request_params = '{"reasoning_effort":"medium","private":"private-param"}'
[models."local/a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[agent]
description = "Review changes"
skills = []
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
async fn effective_facts_follow_residency_without_exposing_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(dir.path());
    let root = ProductRoot::existing(&dir.path().join("runtime")).unwrap();
    let workspace = dir.path().join("private-workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("AGENTS.md"), "private-instructions").unwrap();
    let cwd = workspace.canonicalize().unwrap();
    manager
        .seed_workspaces(std::slice::from_ref(&cwd))
        .await
        .unwrap();
    let session = manager
        .create_session(SessionPersistentState {
            cwd,
            model: None,
            session_config: None,
            session_resources: None,
        })
        .await
        .unwrap()
        .session;
    let runtime = manager.load(&session.id, None).await.unwrap();
    let conversation_id = runtime.conversation_id().clone();
    let fleet = create(&root);
    let membership_id = command(
        &root,
        FleetAction::Join {
            fleet_id: fleet.clone(),
            session_id: session.id.clone(),
            conversation_id: conversation_id.clone(),
        },
    )
    .membership_id
    .unwrap();
    let read = || {
        request(
            &root,
            &manager.fleet_observer(),
            &fleet,
            None,
            FleetCardRequest::Describe {
                membership_id: membership_id.clone(),
            },
        )
        .unwrap()
        .peers
        .remove(0)
    };
    let live = read();
    assert!(!serde_json::to_string(&live).unwrap().contains("private-"));
    let facts = live.effective.unwrap();
    assert_eq!(facts.description.as_deref(), Some("Review changes"));
    assert_eq!(facts.model.as_deref(), Some("local/a"));
    assert_eq!(facts.reasoning_level.as_deref(), Some("medium"));
    assert_eq!(facts.skills, Vec::<Capability>::new());
    assert_eq!(facts.workflows, Some(vec![]));
    let mut selection = crate::model::session::SessionModelConfig::of(
        crate::model::catalog::ModelRef::parse("local/a").unwrap(),
    );
    selection
        .request_params
        .insert("reasoning_effort".into(), json!("high"));
    manager.set_model(&session.id, selection).await.unwrap();
    assert_eq!(
        read().effective.unwrap().reasoning_level.as_deref(),
        Some("high")
    );
    manager.unload(&conversation_id).await.unwrap();
    let unloaded = read();
    assert_eq!(unloaded.status, NativeStatus::NotLoaded);
    assert!(unloaded.effective.is_none());
}
