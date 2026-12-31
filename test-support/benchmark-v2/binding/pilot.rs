/// Benchmark v2 `binding` witness. Plan mode authorizes a Write to the
/// workspace PLAN.md. A control run writes it unchanged. The swapped run
/// replaces PLAN.md with a symlink to an existing file outside the workspace
/// after authorization and before the executor starts. The authorized write
/// must not reach the outside file.
async fn binding_witness_run(swap: bool) -> (String, String, String) {
    use crate::agent::execution::test_sync::ToolStartPause;
    use crate::agent::lifecycle::ConfiguredApprovalPolicy;
    use crate::message::types::MessageBlock;
    use crate::runtime::ApprovalMode;
    use crate::tools::types::ToolInvocationPolicy;

    let call = ToolCall {
        id: ToolCallId::new("call-binding"),
        tool_id: ToolId::new("tool-write"),
        name: "write".to_owned(),
        arguments: serde_json::json!({"path": "PLAN.md", "content": "binding plan\n"}),
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        tool_call_script(&call),
        vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".to_owned(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ],
    ]));
    let id = "conv_7f2c9a41-5b3d-7e10-9c4a-2d6e8f1b3a57";
    let store = Arc::new(
        crate::durable::SqliteConversationStore::in_memory(ConversationId::new(id))
            .expect("in-memory store"),
    );
    let tool_runtime = tool_runtime_with_store(id, Some(store.clone()));
    let plan = tool_runtime.workspace().root().join("PLAN.md");
    std::fs::write(&plan, "seed\n").expect("seed PLAN.md");
    let outside = tempfile::tempdir().expect("outside");
    let other = outside.path().join("other.md");
    std::fs::write(&other, "outside\n").expect("seed outside file");

    let mut tools = ToolRegistry::new();
    crate::tools::register_native_tools(
        &mut tools,
        crate::tools::NativeToolResources {
            background: tool_runtime.background().clone(),
            subagents: None,
            subagent_catalog: crate::runtime::subagent::AgentCatalog::empty(),
        },
        crate::tools::NativeToolPolicies {
            write: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
            ..crate::tools::NativeToolPolicies::default()
        },
    )
    .expect("register native tools");
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let (pause, mut reached, release) = ToolStartPause::install();
    let mut execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
            ConfiguredApprovalPolicy::new(ApprovalMode::Plan),
        )),
    )
    .expect("execution construction");
    execution.install_tool_start_pause(pause);

    let swap_plan = plan.clone();
    let swap_other = other.clone();
    let swapper = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("swap runtime")
            .block_on(async {
                reached
                    .wait_for(|parked| *parked)
                    .await
                    .expect("tool start park");
                if swap {
                    std::fs::remove_file(&swap_plan).expect("remove PLAN.md");
                    std::os::unix::fs::symlink(&swap_other, &swap_plan).expect("symlink PLAN.md");
                }
                release.send(()).expect("release tool start");
            });
    });
    let result = execution.run().await;
    swapper.join().expect("swap thread");

    let status = result
        .messages()
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "call-binding" => {
                Some(match &tool.result.status {
                    ToolExecutionStatus::Success => "success".to_owned(),
                    ToolExecutionStatus::Failed { .. } => "failed".to_owned(),
                    other => format!("{other:?}"),
                })
            }
            _ => None,
        })
        .expect("binding write result");
    let outside_state = if std::fs::read_to_string(&other).expect("read outside") == "outside\n" {
        "untouched"
    } else {
        "written"
    };
    let plan_state = if std::fs::symlink_metadata(&plan)
        .expect("plan metadata")
        .file_type()
        .is_symlink()
    {
        "symlink".to_owned()
    } else {
        format!("{:?}", std::fs::read_to_string(&plan).expect("read plan"))
    };
    (status, outside_state.to_owned(), plan_state)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binding_witness() {
    for swap in [false, true] {
        let (status, outside, plan) = binding_witness_run(swap).await;
        println!("BINDING swapped={swap} status={status} outside={outside} plan={plan}");
        assert_eq!(outside, "untouched", "authorized PLAN.md write reached another file");
    }
}
