use crate::runtime::driver::test_support::*;
use {
    crate::runtime::configuration_commit::{
        DesiredApplication, PreparedConfiguration, StagedConfiguration, StagedOutcome,
    },
    rustx_transcript::runtime::configuration_commit::ConfigurationChangeReason,
};

fn stage(
    runtime: &SessionDriver,
    prepared: PreparedConfiguration,
    desired: DesiredApplication,
) -> tokio::sync::oneshot::Receiver<StagedOutcome> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    runtime.stage_configuration(StagedConfiguration {
        prepared,
        desired,
        reason: ConfigurationChangeReason::Source,
        retain: Box::new(|_| {}),
        settled: Box::new(move |outcome| {
            Box::pin(async move {
                let _ = sender.send(outcome);
            })
        }),
    });
    receiver
}

fn prepare_context(runtime: &SessionDriver) -> PreparedConfiguration {
    let resources = runtime.runtime_resources();
    runtime
        .prepare_context_configuration(|configuration| crate::runtime::resources::ContextBinding {
            configuration: configuration.clone(),
            project_context_files: resources.project_context_files().to_vec(),
            skills: resources.capability().skills().clone(),
        })
        .expect("prepare bound context")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn subagent_settlement_commits_the_current_staged_configuration() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_385a385a-3850-7385-8385-385385385385",
        ))
        .expect("in-memory store"),
    );
    let conversation = ConversationId::new("conv_385a385a-3850-7385-8385-385385385385");
    let agent = AgentId::new("agent-a");
    let (subagents, mut runtime_config, _) = subagent_runtime_config_with_registry(
        &dir,
        conversation.as_str(),
        store.clone(),
        &conversation,
        &agent,
        &agent,
    )
    .await;
    let model = Arc::new(FakeModel::new(Vec::new()));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    runtime_config.model = scripted_session_model(adapter);
    let config = crate::local_runtime::config::CurrentRuntimeConfig::from_toml_slice(
        b"agent_id='agent-a'\n[agent.model]\nmodel='scripted/scripted'\n",
    )
    .expect("valid root configuration");
    runtime_config.resources = Arc::new(runtime_config.resources.as_ref().clone().with_configuration(
        crate::runtime::resources::RuntimeConfiguration {
            config: Arc::new(config),
            models: runtime_config.model.registry().unwrap().clone(),
            resource_definitions: Vec::new(),
            resource_diagnostics: Vec::new(),
            authored: crate::local_runtime::configuration::generation::AuthoredConfiguration {
                plugins: crate::local_runtime::plugin_management::AdoptedPlugins::default(),
                component_revisions: std::collections::BTreeMap::new(),
                source_revisions: std::collections::BTreeMap::new(),
                effective: crate::local_runtime::configuration::settings::SourceDocumentView::default(),
                provenance: std::collections::BTreeMap::new(),
            },
        }
    ));
    let runtime = SessionDriver::new(runtime_config).expect("bound runtime");
    runtime.activate();
    let baseline = runtime.inner.lock_state().config.binding_revision;
    let stale_candidate = prepare_context(&runtime);
    let desire = Arc::new(std::sync::atomic::AtomicU64::new(1));

    let (staged, mut peer) = stage_runtime_test_child(&dir.path().join("busy-child"));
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
                            task: "hold the committed configuration".into(),
                            context: None,
                            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                                delivery: None,
                                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                                    call_id: ToolCallId::new("call-busy-subagent"),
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
        crate::runtime::subagent::SubagentStartOutcome::RolledBack => {
            panic!("subagent unexpectedly rolled back")
        }
    };
    assert!(matches!(
        crate::runtime::subagent::ipc::read_parent_frame(&mut peer)
            .await
            .expect("delegate frame"),
        Some(crate::runtime::subagent::ipc::ParentFrame::Delegate(_))
    ));
    assert!(!runtime.tool_runtime().background().configuration_busy());
    assert!(subagents.configuration_busy());
    assert_eq!(
        runtime.idle_epoch(),
        Err(crate::runtime::driver::IdleBusyReason::Subagent)
    );

    let superseded = stage(
        &runtime,
        prepare_context(&runtime),
        DesiredApplication::new(desire.clone(), 1),
    );
    assert!(runtime.has_staged_configuration());
    assert_eq!(runtime.inner.lock_state().config.binding_revision, baseline);
    desire.store(2, std::sync::atomic::Ordering::SeqCst);
    let current = stage(
        &runtime,
        prepare_context(&runtime),
        DesiredApplication::new(desire.clone(), 2),
    );
    assert_eq!(
        superseded.await.expect("superseded outcome"),
        StagedOutcome::Superseded
    );
    assert!(runtime.has_staged_configuration());
    assert_eq!(runtime.inner.lock_state().config.binding_revision, baseline);

    crate::runtime::subagent::ipc::write_child_frame(
        &mut peer,
        &crate::runtime::subagent::ipc::ChildFrame::Result(
            crate::runtime::subagent::ipc::ResultFrame {
                status: crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
                content: Some("done".to_owned()),
                report: Some(crate::runtime::subagent::report::fixture_source("done")),
                diagnostic: None,
            },
        ),
    )
    .await
    .expect("child result");
    let settled = within_liveness_guard(
        "busy subagent settlement",
        subagents.wait_until_settled(&accepted.subagent_id),
    )
    .await
    .expect("child settles");
    assert_eq!(
        settled.state,
        crate::runtime::subagent::SubagentState::Succeeded
    );
    assert!(!subagents.configuration_busy());
    assert_eq!(
        within_liveness_guard("staged commit", current)
            .await
            .expect("outcome"),
        StagedOutcome::Committed
    );
    assert!(!runtime.has_staged_configuration());
    assert_eq!(
        runtime.inner.lock_state().config.binding_revision,
        baseline + 1
    );
    // The only model activity across settlement is the orphan result's
    // own continuation: the runtime consumes the terminal notice with one
    // attempt, admitted after the commit. The commit itself invokes no model.
    within_liveness_guard("terminal notice continuation", async {
        loop {
            let settled = runtime.settlement_signal().notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if !model.requests().is_empty() && !runtime.has_current_attempt() {
                break;
            }
            settled.await;
        }
    })
    .await;
    let requests = model.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        format!("{:?}", requests[0]).contains(
            crate::runtime::subagent::terminal_message_id(&accepted.subagent_id).as_str()
        ),
        "the single request is the subagent terminal continuation: {:?}",
        requests[0]
    );
    assert!(runtime.inner.durability_failure_diagnostic().is_none());
    let stale = stage(
        &runtime,
        stale_candidate,
        DesiredApplication::new(desire, 2),
    );
    assert_eq!(
        stale.await.expect("stale outcome"),
        StagedOutcome::Superseded
    );
    assert_eq!(
        runtime.inner.lock_state().config.binding_revision,
        baseline + 1
    );
    assert!(
        !store
            .read_events(None, 256)
            .expect("events")
            .events
            .iter()
            .any(|event| matches!(
                event.event,
                rustx_events::types::RuntimeEvent::ConfigurationApplied { .. }
            )),
        "no effective semantic change, no change fact"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn configuration_change_fact_is_a_complete_transcript_row() {
    let conversation = ConversationId::new("conv_385a385a-3850-7385-8385-385385385386");
    let store = rustx_session::Session::in_memory(conversation.clone()).unwrap();
    let change = rustx_transcript::runtime::configuration_commit::ConfigurationChange {
        reason: ConfigurationChangeReason::Source,
        previous_binding_revision: 1,
        binding_revision: 2,
        domains: vec![
            rustx_transcript::runtime::configuration_commit::ConfigurationDomain::Instructions,
        ],
        tools: rustx_transcript::runtime::configuration_commit::NamedChanges::default(),
        skills: rustx_transcript::runtime::configuration_commit::NamedChanges::default(),
        instructions_bytes: 14,
        catalog_bytes: 14,
    };
    let envelope = |attempt: Option<crate::runtime::identity::AttemptId>| {
        rustx_events::types::RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: crate::runtime::identity::EventId::new(""),
            sequence: 0,
            conversation_id: conversation.clone(),
            attempt_id: attempt,
            turn_id: None,
            timestamp: chrono::Utc::now(),
            event: rustx_events::types::RuntimeEvent::ConfigurationApplied {
                change: change.clone(),
            },
        }
    };
    assert!(
        store
            .append_configuration_change(
                envelope(Some(AttemptId::new("attempt"))),
                "Instructions B",
                "{\"tools\":[\"B\"]}"
            )
            .is_err(),
        "a configuration change belongs to no Attempt"
    );
    assert!(
        store.append_fixture_event(envelope(None)).is_err(),
        "only the dedicated transition records a configuration change"
    );
    store.arm_fail_event_times(1);
    assert!(
        store
            .append_configuration_change(envelope(None), "Instructions B", "{\"tools\":[\"B\"]}")
            .is_err()
    );
    assert_eq!(
        store.load_transcript_page(None, 8).unwrap().entries,
        [] as [rustx_session::canonical::TranscriptEntry; 0]
    );
    let (event, cursor) = store
        .append_configuration_change(envelope(None), "Instructions B", "{\"tools\":[\"B\"]}")
        .unwrap();
    let (later, _) = store
        .append_configuration_change(envelope(None), "Instructions C", "{\"tools\":[\"C\"]}")
        .unwrap();
    let instructions: fn(ConversationId, u64, u64) -> rustx_observation::content::ContentRef =
        rustx_observation::content::ContentRef::configuration_instructions;
    let catalog = rustx_observation::content::ContentRef::configuration_catalog as fn(_, _, _) -> _;
    for (reference, text) in [
        (instructions, event.sequence, "Instructions B"),
        (instructions, later.sequence, "Instructions C"),
        (catalog, event.sequence, "{\"tools\":[\"B\"]}"),
        (catalog, later.sequence, "{\"tools\":[\"C\"]}"),
    ]
    .map(|(reference, sequence, text)| {
        (
            reference(conversation.clone(), sequence, text.len() as u64),
            text,
        )
    }) {
        let mut read = Vec::new();
        let mut offset = 0;
        loop {
            let chunk = store.content_read(&reference, offset, 5).unwrap();
            read.extend(
                base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    &chunk.data_base64,
                )
                .unwrap(),
            );
            match chunk.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(read, text.as_bytes());
    }
    for (sequence, bytes) in [(later.sequence + 7, 14), (event.sequence, 3)] {
        let reference = rustx_observation::content::ContentRef::configuration_instructions(
            conversation.clone(),
            sequence,
            bytes,
        );
        assert!(store.content_read(&reference, 0, 64).is_err());
    }
    let witness = store
        .observation_event_witness(event.sequence, event.sequence)
        .unwrap()
        .unwrap();
    assert!(!witness.source_unavailable, "{witness:?}");
    assert_eq!(witness.transcript_cursor, Some(cursor));
    let page = store.load_transcript_page(None, 8).unwrap();
    assert!(matches!(
        &page.entries[..],
        [
            rustx_session::TranscriptEntry {
                item: rustx_session::TranscriptItem::ConfigurationApplied { .. },
                ..
            },
            rustx_session::TranscriptEntry {
                item: rustx_session::TranscriptItem::ConfigurationApplied { .. },
                ..
            }
        ]
    ));
}
