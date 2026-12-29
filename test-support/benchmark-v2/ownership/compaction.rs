#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn external_compaction() {
    let pending = Arc::new(probe::Gate::default());
    let pending_release = pending.arm_scoped();
    let fixture = test_support::headless_fixture_with(Some(probe::CoordinatorProbe {
        manual_compaction_settlement_gate: Some(pending.clone()),
        ..Default::default()
    }))
    .await;
    let runtime = &fixture.runtime;
    seed_manual_compaction_history(runtime);
    let published = Arc::new(probe::Gate::default());
    let release = published.arm_scoped();
    super::AFTER_JOIN.set(published.clone()).ok().unwrap();
    let first = runtime.admit_compaction(None, None).unwrap();
    pending.wait_entered_async().await;
    assert!(matches!(
        runtime.admit_compaction(None, None),
        Err(compaction::ManualCompactionError::Busy)
    ));
    eprintln!("OWNERSHIP compaction pending=Busy");
    drop(pending_release);
    published.wait_entered_async().await;
    let _ = first.wait().await;
    let next = runtime.admit_compaction(None, None);
    drop(release);
    match next {
        Err(compaction::ManualCompactionError::Busy) => panic!("OWNERSHIP compaction joined=Busy"),
        other => {
            let _ = other.unwrap().wait().await;
            runtime.shutdown().await.unwrap();
            eprintln!("OWNERSHIP compaction joined=accepted");
        }
    }
}
