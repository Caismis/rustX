    let wait = recovered.request(|id| RuntimeClientRequest::AgentWait {
        id: rustx::runtime_client::RequestId::new(id), agent_id,
    }).await;
    let response = recovered.request(|id| RuntimeClientRequest::Shutdown {
        id: rustx::runtime_client::RequestId::new(id),
    }).await;
    let shutdown = matches!(response.result, Some(RuntimeClientResult::ShutdownCompleted));
    if !shutdown {
        assert!(matches!(&response.error,
            Some(rustx::runtime_client::RuntimeClientError::RuntimeFailure { message })
                if message.contains("physical settlement is unresolved")), "{response:?}");
    }
    let (status, stderr) = recovered.close_and_wait().await;
    assert!(status.success(), "{stderr}");
    let waited = wait.error.is_none() && wait.result.is_some();
