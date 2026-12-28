#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn witness672() {
    Box::pin(bounded(async {
        let f = Fixture::with_session_count(None, 0).await;
        register_workspace(&f).await;
        let api = connection(&f).await;
        plugin(&user_root(&f), "demo");
        let mut observations = Vec::new();
        let user = json!({"kind":"user"});
        let workspace = json!({"kind":"workspace", "directory":f.workspaces[0]});
        for (scope, enabled) in [(&user,true), (&workspace,false)] {
            binding(&api, scope, "demo", json!({"enabled":enabled})).await;
            let session = f.manager.create_session(SessionPersistentState {
                cwd: f.workspaces[0].clone(), session_config: None, session_resources: None, model: None,
            }).await.unwrap().session;
            f.manager.load(&session.id, None).await.unwrap();
            let rt = f.manager.configuration_runtime(&session.id).unwrap();
            let name = crate::tools::mcp::plugin_registration("demo", "fixture");
            observations.push(rt.runtime_resources().capability().mcp_servers().contains_key(&name));
        }
        f.close().await;
        assert_eq!(observations, [true, false], "new session registration");
    })).await;
}
