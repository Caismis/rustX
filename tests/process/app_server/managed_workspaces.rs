use super::{
    Fixture, SessionConfigInput, SessionPersistentState, attach, bounded, driver,
    effective_tool_deadline, initialize_client, isolated_server_pair, picker_request, result,
    terminate, websocket_startup,
};
use rustx::app_server::protocol::{DynamicTools, Method, MethodResult};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf};
use uuid::Uuid;

#[tokio::test]
async fn managed_workspaces_keep_independent_roots_and_recover_after_restart() {
    bounded(Box::pin(async {
        const SECRET: &str = "managed-workspace-test-authority-0123456789abcdef";
        let fixture = Fixture::new().await;
        let (_bin, executable) = isolated_server_pair();
        let root = fixture.root.path();
        let token_file = root.join("picker-token");
        fs::write(&token_file, SECRET).unwrap();
        fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600)).unwrap();
        let spawn = || {
            fixture.command_with_program(executable.clone(), "ws://127.0.0.1:0")
                .arg("--token-file").arg(root.join("token"))
                .arg("--product-host-token-file").arg(&token_file)
                .spawn().unwrap()
        };
        let mut server = spawn();
        let (endpoint, _stderr) = websocket_startup(&mut server).await;
        let request = |record| picker_request(&endpoint, SECRET, record);
        let source = root.join("designer");
        fs::create_dir_all(source.join(".agents/tools")).unwrap();
        fs::write(source.join(".agents/tools/ignored"), "private").unwrap();
        fs::write(source.join("project.txt"), "private").unwrap();
        fs::write(source.join("AGENTS.md"), "Design instructions").unwrap();
        fs::write(source.join("rustx.toml"), "[tool_deadline_policy]\nhard_deadline_seconds = 31\n").unwrap();
        let registered = request(json!({"operation":"register","path":source})).await;
        let id = &registered["Ok"]["id"];
        assert_eq!(registered["Ok"]["template_eligible"], true, "{registered}");
        let inspect = |id| json!({"operation":"inspect-template","workspace_id":id});
        let reviewed = request(inspect(id.clone())).await;
        assert_eq!(reviewed["Ok"]["files"],json!(["AGENTS.md","rustx.toml"]),"{reviewed}");
        let blank = || json!({"operation":"create-managed-workspace","operation_id":Uuid::new_v4(),"caller":"console","display_name":"Independent"});
        let copy = || {
            let mut body = blank();
            body["source_workspace_id"] = id.clone();
            body["revision"] = reviewed["Ok"]["revision"].clone();
            body
        };
        let first = copy();
        let (a, retry) = tokio::join!(request(first.clone()), request(first.clone()));
        assert!(a["Ok"]["id"].is_string(), "{a}");
        assert_eq!(a,retry);
        let mut conflict = first.clone();
        conflict["display_name"] = json!("Conflict");
        assert!(request(conflict).await["Err"].is_object());
        let b = request(copy()).await;
        let empty = request(blank()).await;
        assert!(b["Ok"]["id"].is_string(),"{b}");
        assert!(empty["Ok"]["id"].is_string(),"{empty}");
        assert_ne!(a["Ok"]["path"],b["Ok"]["path"]);
        assert_eq!(a["Ok"]["template_eligible"],false);
        assert_eq!(a["Ok"]["source_workspace_id"],*id);
        let copy_review = request(inspect(a["Ok"]["id"].clone())).await;
        assert_ne!(reviewed["Ok"]["revision"], copy_review["Ok"]["revision"]);
        let publication = json!({"operation":"set-template-eligibility", "workspace_id":a["Ok"]["id"], "eligible":true,"revision":copy_review["Ok"]["revision"]});
        assert!(request(publication).await.get("Ok").is_some());
        let remove = request(json!({"operation":"remove","workspace_id":id})).await;
        assert!(remove.get("Ok").is_some(),"{remove}");
        assert!(source.is_dir());
        fs::rename(&source,root.join("moved")).unwrap();
        terminate(&server);
        assert!(server.wait().await.unwrap().success());

        let mut server = spawn();
        let (endpoint, _stderr) = websocket_startup(&mut server).await;
        let request = |record| picker_request(&endpoint, SECRET, record);
        let lookup = |caller| json!({"operation":"lookup-managed-workspace","caller":caller,"operation_id":first["operation_id"]});
        assert_eq!(request(lookup("console")).await["Ok"]["id"],a["Ok"]["id"]);
        assert_eq!(request(lookup("other")).await["Ok"]["status"],"missing");
        assert_eq!(request(first).await["Ok"]["id"],a["Ok"]["id"]);
        let client = driver::websocket(&endpoint).await;
        initialize_client(&client).await;
        for (index, workspace) in [a,b,empty].into_iter().enumerate() {
            let path = PathBuf::from(workspace["Ok"]["path"].as_str().unwrap());
            assert!(!path.join("project.txt").exists());
            assert!(!path.join(".agents/tools").exists());
            assert_eq!(path.join("AGENTS.md").exists(),index!=2);
            let MethodResult::SessionTransition {session,..}=result(&client,Method::SessionCreate{
                settings:SessionPersistentState::from_input(&SessionConfigInput::new(path)),
                input_references:None,submission:false,dynamic_tools:DynamicTools::default(),
            }).await else { panic!("expected a new independent session") };
            if index!=2 {
                let target=attach(&client,session.id,10+i64::try_from(index).unwrap()*3).await;
                assert_eq!(effective_tool_deadline(&client,target).await,31_000);
            }
            let deletion = request(json!({"operation":"delete-managed-workspace","workspace_id":workspace["Ok"]["id"]})).await;
            assert!(deletion["Err"].is_object(),"{deletion}");
        }
        drop(client);
        terminate(&server);
        assert!(server.wait().await.unwrap().success());
    })).await;
}
