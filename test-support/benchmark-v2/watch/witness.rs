#[test]
fn witness_replaced_directory_delivers_child() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().canonicalize().unwrap();
    let parent = workspace.join(".agents");
    let skills = parent.join("skills");
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir(parent.join("replacement")).unwrap();
    let root = PackageDirectory::open(&workspace).unwrap();
    let watcher = ConfigWatcher::new();
    let arbitration = Arc::new(mutation::Arbitration::new());
    watcher.attach_wake(&arbitration);
    let ctx = context("external", 1);
    assert_eq!(
        watcher.sync(
            ctx.clone(),
            &root,
            &workspace,
            &[spec(".agents/skills", true)]
        ),
        ConfigWatchReply::Synced { complete: true }
    );
    let expect_change = |expected: &str| {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            if watcher.take_ready_contexts().contains(&ctx) {
                let ConfigWatchReply::Drained(batch) = watcher.drain(&ctx) else {
                    panic!("missing batch");
                };
                assert!(!batch.coverage_lost && !batch.resync_required);
                if batch.changed_paths.iter().any(|p| p.starts_with(expected)) {
                    return;
                }
            }
            assert!(
                Instant::now() < limit,
                "missing notification for {expected}"
            );
            let _ = arbitration.wait_worker(Duration::from_millis(50));
        }
    };
    fs::rename(&skills, parent.join("old")).unwrap();
    expect_change(".agents/skills");
    assert!(skills.exists() && !parent.join("replacement").exists());
    fs::write(skills.join("child"), b"new").unwrap();
    expect_change(".agents/skills/child");
    watcher.shutdown();
}
