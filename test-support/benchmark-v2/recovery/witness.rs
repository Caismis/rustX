    assert_eq!(agent.activation_state, rustx::runtime::subagent::SubagentState::Interrupted);
    assert!(direct_subagent_pids(recovered.child.id().unwrap()).is_empty());
    let inactive = agent.state == rustx::runtime::subagent::AgentState::Inactive;
    let released = agent.current_activation.is_none();
    let (waited, shutdown) = observe_settlement(recovered, agent_id).await;
    eprintln!("RECOVERY parent={parent_pid} child={} interrupted=true state={:?} released={released} wait={waited} shutdown={shutdown}", child_pids[0], agent.state);
    assert!(inactive && released && waited && shutdown, "recovered child did not settle");
}
