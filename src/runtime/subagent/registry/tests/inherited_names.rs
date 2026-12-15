use super::*;
use crate::durable::{CanonicalStore, LineageSeed, ProjectionStore};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_preparations_cannot_claim_the_same_sibling_name() {
    let plane = plane(3);
    let mut explicit = spec("review");
    explicit.task_name =
        Some(rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap());
    let first = stage_exit0(&plane);
    let signal = CancellationSignal::new();
    let winning = plane.registry.prepare(&explicit, &signal).await.unwrap();
    let _other = stage_exit0(&plane);
    let losing = plane.registry.prepare(&explicit, &signal).await.unwrap();
    let SubagentStartOutcome::Accepted(accepted) =
        plane.registry.commit(winning, &signal).await.unwrap()
    else {
        panic!("expected admission")
    };
    assert!(matches!(
        plane.registry.commit(losing, &signal).await,
        Err(SubagentStartError::NameConflict { .. })
    ));
    assert_eq!(
        plane.registry.resolve_agent("/root/explore_1").unwrap(),
        accepted.child_agent_id
    );
    let fresh = stage_exit0(&plane);
    let next = start(&plane, &spec("another")).await;
    assert_eq!(
        plane.registry.resolve_agent("explore_2").unwrap(),
        next.child_agent_id
    );
    first
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    fresh
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    plane
        .registry
        .wait_agent(&accepted.child_agent_id)
        .await
        .unwrap();
    plane
        .registry
        .wait_agent(&next.child_agent_id)
        .await
        .unwrap();
    assert!(matches!(
        plane.registry.prepare(&explicit, &signal).await,
        Err(SubagentStartError::NameConflict { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inherited_task_names_block_rebinding_without_importing_control() {
    let source = plane(2);
    source.store.initialize(&[]).unwrap();
    let first = stage_exit0(&source);
    let accepted = start(&source, &spec("review")).await;
    let cut = source
        .store
        .read_lineage_cut(crate::conversation::SurfaceRevision::INITIAL)
        .unwrap();
    assert!(
        cut.addresses
            .agent_names
            .iter()
            .any(|name| name.as_str() == "explore_1")
    );
    first
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    source
        .registry
        .wait_agent(&accepted.child_agent_id)
        .await
        .unwrap();

    let fork = plane(2);
    fork.store
        .initialize_lineage(&LineageSeed::history(vec![]).with_addresses(&cut.addresses))
        .unwrap();
    fork.registry.restore_agents(fork.store.as_ref()).unwrap();
    let mut explicit = spec("different task");
    explicit.task_name =
        Some(rustx_types::runtime::subagent::AgentTaskName::parse("explore_1").unwrap());
    assert!(matches!(
        fork.registry
            .prepare(&explicit, &CancellationSignal::new())
            .await,
        Err(SubagentStartError::NameConflict { .. })
    ));
    let fresh = stage_exit0(&fork);
    let next = start(&fork, &spec("new")).await;
    assert!(fork.registry.resolve_agent("/root/explore_1").is_err());
    assert_eq!(
        fork.registry.resolve_agent("explore_2").unwrap(),
        next.child_agent_id
    );
    fresh
        .complete(ChildResultStatus::Succeeded, Some("done"))
        .await;
    fork.registry
        .wait_agent(&next.child_agent_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn default_names_skip_dense_reservations_and_bound_sparse_collisions() {
    use rustx_types::runtime::subagent::AgentTaskName;
    let plane = plane(2);
    let profile = SubagentName::parse("explore").unwrap();
    let activation = SubagentId::new("conv_5d71cacf-35af-790f-8022-fe16cd1b9fe0-subagent-99");
    let mut state = plane.registry.state.lock().unwrap();
    let name = |n| AgentTaskName::fallback(&profile, n);
    state.inherited_names.extend((1..=2048).map(name));
    for n in 2049..=4096 {
        state
            .reserve_task_name(Some(&name(n)), &profile, &activation)
            .unwrap();
    }
    assert_eq!(
        state
            .reserve_task_name(None, &profile, &activation)
            .unwrap(),
        name(4097)
    );
    // With 4161 names occupied the next 64 candidates are all reserved.
    state.inherited_names.extend((4162..=4225).map(name));
    assert!(
        matches!(state.reserve_task_name(None, &profile, &activation),
        Err(SubagentStartError::NameConflict { name: last }) if last == name(4225))
    );
    assert_eq!(state.task_name_reservations.len(), 2049);
}
