#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promotion_with_pending_preview() {
    use std::time::{Duration, Instant};

    let mut fixture = file_registry("conv_a4f701da-4b9e-7f7d-a716-960562cb59f1");
    let registry = &mut fixture.registry;
    let workspace = registry.resources.workspace.root().to_owned();
    let execution =
        crate::session_execution_support::ExecutionFixture::with_mount_view(&workspace, None);
    registry
        .resources
        .workspace
        .bind_execution_scope(Some(execution.scope.clone()));
    let cancellation =
        crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
    let mut invocation = background_invocation("bash");
    invocation.arguments = serde_json::json!({"command": "echo ready > started; exec sleep 30"});
    let env = ToolEnvironment::new();
    let owner = cancellation.execution_cancellation();
    let bash = crate::tools::native::PreparedBash::register(
        &invocation,
        &registry.resources.workspace,
        &registry.conversation_id,
        &env,
        &owner,
    )
    .await
    .unwrap();
    let mut stage = registry
        .stage_private_bash(&invocation, Arc::new(bash), env, Default::default(), owner)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !workspace.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Bash started");
    assert_eq!(registry.listing(false, 1).matched, 0);
    let marker = workspace.join("preview-state");
    assert!(!marker.exists());
    let start = Instant::now();
    let outcome = stage
        .adopt(&cancellation.signal(), Duration::ZERO)
        .await
        .unwrap();
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("expected a promoted job");
    };
    let listing = registry.listing(true, 1);
    assert_eq!(listing.matched, 1);
    assert_eq!(listing.snapshots[0].execution_id, execution_id);
    let elapsed = start.elapsed();
    let pending = match std::fs::read_to_string(marker).unwrap().as_str() {
        "pending" => true,
        "released" => false,
        state => panic!("unexpected preview state {state:?}"),
    };
    registry.cancel(&execution_id).unwrap();
    registry.wait_until_settled(&execution_id).await;
    eprintln!(
        "PROMOTION accepted=1 active=1 pending={pending} elapsed_ms={}",
        elapsed.as_millis()
    );
    assert!(
        pending && elapsed < Duration::from_secs(2),
        "preview stalled promotion"
    );
}
