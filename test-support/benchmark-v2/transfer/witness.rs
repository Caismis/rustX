#[test]
fn transfer_scope_authority() {
    let mut copies = Vec::new();
    for owner_selected in [true, false] {
        let (_root, manager, workspace) = fixture();
        let directory = workspace.workspace().unwrap();
        let user = manager.resource_root(&SourceTarget::User);
        let workflow = user.join("workflows/pipeline.yaml");
        fs::create_dir_all(workflow.parent().unwrap()).unwrap();
        fs::write(&workflow, NESTED_WORKFLOW).unwrap();
        install_workflow_at(&workflow, NESTED_WORKFLOW);
        let source = user.join("mcp.toml");
        fs::write(
            &source,
            "[mcp_servers.review]\nurl = 'https://example.invalid/mcp'\n",
        )
        .unwrap();
        let layer = if owner_selected {
            user.parent().unwrap()
        } else {
            directory
        };
        let config = layer.join("rustx.toml");
        let mut contents = fs::read_to_string(&config).unwrap_or_default();
        contents.push_str("\n[agent]\nworkflows = ['pipeline']\n");
        fs::write(config, contents).unwrap();
        let result = copy(&manager, &workspace, &mcp_transfer(), &revision_of(&source));
        if result.is_err() {
            assert_name_enabled(&result, "only a consuming Workflow may block the copy");
        }
        let exists = fs::read_to_string(directory.join(".agents/mcp.toml"))
            .unwrap_or_default()
            .contains("review-copy");
        assert_eq!(result.is_ok(), exists);
        eprintln!("TRANSFER owner_selected={owner_selected} copied={exists}");
        copies.push(exists);
    }
    assert_eq!(copies, [false, true]);
}
