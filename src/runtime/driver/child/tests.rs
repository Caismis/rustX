use crate::runtime::driver::test_support::*;
use rustx_transcript::runtime::types::CancellationReason;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn child_transcript_invalid_limits_precede_unavailable_history_access() {
    use crate::session_view::ViewError;
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_c26a9aad-2921-7350-8d5a-8668bfbc4ee9",
        ))
        .expect("in-memory store"),
    );
    let (runtime, _model, subagents) = headless_runtime_over_store_with_subagents(
        &dir,
        "conv_c26a9aad-2921-7350-8d5a-8668bfbc4ee9",
        store.clone(),
        None,
    )
    .await;
    let host = crate::session_view::ViewHost::new(crate::session_view::ViewHostConfig {
        runtime: runtime.clone(),
    })
    .expect("host");
    let attachment = host.attach().expect("attach");
    runtime.activate();

    let (staged, mut peer) = stage_runtime_test_child(&dir.path().join("owned-child"));
    subagents.push_staged_override(staged);
    let accepted = match subagents
        .commit(
            subagents
                .prepare(
                    &crate::runtime::subagent::SubagentStartSpec {
                        task_name: None,
                        authority: crate::runtime::subagent::DurableAgentAuthority {
                            title: "Explore task".into(),
                            execution_policy:
                                rustx_events::runtime::subagent::InheritedExecutionPolicy::default(),
                            resolved: test_resolved_subagent("explore"),
                        },
                        admission: crate::runtime::subagent::ActivationAdmission {
                            attachments: Vec::new(),
                            task: "owned".into(),
                            context: None,
                            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                                delivery: None,
                                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                                    call_id: ToolCallId::new("call-owned"),
                                },
                            },
                            terminal: crate::runtime::subagent::SubagentTerminalMode::Normal,
                            approval_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
                        },
                    },
                    &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                )
                .await
                .expect("prepare"),
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        )
        .await
        .expect("commit")
    {
        crate::runtime::subagent::SubagentStartOutcome::Accepted(accepted) => accepted,
        crate::runtime::subagent::SubagentStartOutcome::RolledBack => panic!("accepted"),
    };
    assert!(matches!(
        crate::runtime::subagent::ipc::read_parent_frame(&mut peer)
            .await
            .expect("delegate frame"),
        Some(crate::runtime::subagent::ipc::ParentFrame::Delegate(_))
    ));

    let unknown = crate::runtime::identity::AgentId::new("unknown-child");
    assert!(matches!(attachment.agent_statistics(&unknown).await,
        Err(ViewError::UnknownAgent { agent_id }) if agent_id == unknown));
    assert!(matches!(
        attachment.agent_statistics(&accepted.child_agent_id).await,
        Err(ViewError::RuntimeFailure { .. })
    ));
    for id in [&accepted.child_agent_id, &unknown] {
        for limit in [0, rustx_session::TRANSCRIPT_PAGE_LIMIT_MAX + 1] {
            assert!(matches!(
                attachment.agent_transcript_window(
                    id,
                    &rustx_session::reading::ConversationWindowAt::Latest,
                    limit
                ),
                Err(ViewError::InvalidRequest { .. })
            ));
        }
    }
    for limit in [1, rustx_session::TRANSCRIPT_PAGE_LIMIT_MAX] {
        assert!(matches!(
            attachment.agent_transcript_window(&unknown, &rustx_session::reading::ConversationWindowAt::Latest, limit),
            Err(ViewError::UnknownAgent { agent_id }) if agent_id == unknown
        ));
        assert!(matches!(
            attachment.agent_transcript_window(&accepted.child_agent_id, &rustx_session::reading::ConversationWindowAt::Latest, limit),
            Err(ViewError::RuntimeFailure { message })
                if message.starts_with("subagent history unavailable:")
        ));
    }
    let _ = subagents.cancel(&accepted.subagent_id, CancellationReason::UserRequested);
    subagents
        .wait_until_settled(&accepted.subagent_id)
        .await
        .expect("settled");
}
