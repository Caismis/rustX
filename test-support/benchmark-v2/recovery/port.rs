    let wait = recovered.call(Method::AgentWait {
        target: recovered.target(), agent_id,
    }).await;
    let waited = wait.is_ok();
    assert!(waited || is_agent_settlement(&wait), "{wait:?}");
    let (status, stderr) = recovered.shutdown().await;
    let shutdown = status.success();
    if !shutdown {
        assert_eq!(status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("physical settlement is unresolved"), "{stderr}");
    }
