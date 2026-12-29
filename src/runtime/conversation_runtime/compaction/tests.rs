use super::ManualCompactionOutcome;
use crate::durable::CanonicalStore;
use crate::durable::JournalStore;
use crate::runtime::conversation_runtime::test_support::*;

fn committed_view(
    outcome: ManualCompactionOutcome,
) -> crate::observation::head::RuntimeClientCompactionView {
    let ManualCompactionOutcome::Compacted {
        operation_id,
        generation,
        checkpoint_id,
        activation_id,
        tokens_before,
        estimated_tokens_after,
    } = outcome
    else {
        panic!("expected committed compaction");
    };
    crate::observation::head::RuntimeClientCompactionView {
        operation_id,
        generation,
        checkpoint_id,
        activation_id,
        tokens_before,
        estimated_tokens_after,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn manual_compaction_commits_and_restores_the_idle_conversation() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, model) = headless_runtime(
        &dir,
        vec![
            one_turn_script(),
            summary_turn_script("compact factual summary"),
            one_turn_script(),
        ],
        None,
        None,
    )
    .await;
    let host = crate::runtime_client::host::RuntimeClientHost::new(
        crate::runtime_client::host::RuntimeClientHostConfig {
            runtime: runtime.clone(),
            replay_limit: None,
        },
    )
    .expect("native client source owner");
    runtime.activate();
    let history = text_content(&"important history ".repeat(512));
    let settled = runtime.settlement_signal();
    let notification = settled.notified();
    tokio::pin!(notification);
    notification.as_mut().enable();
    runtime.submit_inbound(history).await.expect("accepted");
    notification.await;
    assert!(runtime.coordinator_ledger().is_some());
    let canonical_before = runtime.inner.store.load_canonical().unwrap();

    let release_gate = Arc::new(Gate::default());
    let _release_guard = release_gate.arm_scoped();
    runtime
        .inner
        .probe
        .lock()
        .unwrap()
        .get_or_insert_with(CoordinatorProbe::default)
        .manual_compaction_settlement_gate = Some(release_gate.clone());
    let requester = runtime.clone();
    let request = tokio::spawn(async move {
        requester
            .compact_context(
                Some("manual-request-435".to_owned().try_into().unwrap()),
                Some("Preserve the deployment error codes".into()),
            )
            .await
    });
    release_gate.wait_entered();
    assert!(runtime.has_manual_compaction());
    assert!(!runtime.has_current_attempt());
    assert!(
        !request.is_finished(),
        "response cannot precede ownership return"
    );
    assert_eq!(
        runtime
            .inner
            .store
            .load_head()
            .unwrap()
            .compaction_generation,
        1
    );
    let before_release = host
        .checkpoint()
        .expect("frozen native compaction-start cut");
    let manual = before_release
        .snapshot
        .context
        .manual_compaction
        .as_ref()
        .unwrap();
    assert_eq!(
        manual.request_id.as_ref().unwrap().as_str(),
        "manual-request-435"
    );
    assert!(
        !manual.released,
        "display completion cannot precede coordinator ownership return"
    );
    assert!(before_release.snapshot.context.latest_compaction.is_none());
    release_gate.release();
    let outcome = committed_view(request.await.unwrap().expect("manual compaction"));
    host.projection_settled().await;
    assert_eq!(outcome.generation, 1);
    assert!(outcome.estimated_tokens_after < outcome.tokens_before.input_tokens);
    assert!(!runtime.has_current_attempt());
    let active = runtime
        .coordinator_active_ids()
        .expect("restored canonical working set");
    let projection = runtime.inner.store.projected_history().unwrap();
    let projected_originals: Vec<_> = projection
        .messages
        .iter()
        .filter_map(|message| message.canonical_id().cloned())
        .collect();
    assert_eq!(active, projected_originals);
    assert!(
        active
            .iter()
            .all(|id| canonical_before.iter().any(|message| message.id() == id)),
        "the Derived summary cannot acquire a canonical identity"
    );
    let checkpoint = runtime.inner.store.projection_head().unwrap().unwrap();
    assert_eq!(checkpoint.candidate.checkpoint_id, outcome.checkpoint_id);
    assert_eq!(checkpoint.activation.activation, outcome.activation_id);
    assert!(matches!(
        projection.messages[0],
        crate::model::ModelInputMessage::Derived(_)
    ));
    assert_eq!(model.requests().len(), 2, "turn plus summary request");
    assert!(
        serde_json::to_string(&model.requests()[1].messages)
            .unwrap()
            .contains("Preserve the deployment error codes")
    );

    let trace = crate::runtime_client::trace::TraceProjection::new(runtime.inner.store.as_ref())
        .expect("durable trace");
    let row = trace
        .page(None, 32)
        .unwrap()
        .records
        .into_iter()
        .find(|record| record.kind == crate::observation::trace::TraceKind::Compaction)
        .expect("manual compaction is retained in the trajectory");
    assert_eq!(row.state, crate::observation::trace::TraceState::Completed);
    assert!(row.message_id.is_none());
    let start = runtime
        .inner
        .store
        .read_events(None, 64)
        .unwrap()
        .events
        .into_iter()
        .find_map(|event| match event.event {
            crate::events::types::RuntimeEvent::CompactionStarted { operation_id, .. } => {
                Some(operation_id)
            }
            _ => None,
        })
        .expect("original manual operation identity");
    assert_eq!(row.native_id, Some(start.to_string()));
    assert!(row.location.attempt_id.is_none());
    assert!(
        row.collections.is_empty(),
        "no fabricated canonical summary"
    );
    let crate::runtime_client::RuntimeClientResult::ProjectionPage { page } = host
        .inner
        .projection_page(crate::context::checkpoint::ProjectionActivationId(0), 32)
        .unwrap()
    else {
        panic!("immutable ProjectionHistory page")
    };
    let record = page
        .records
        .into_iter()
        .find(|record| record.checkpoint_id == outcome.checkpoint_id)
        .expect("the manual compaction record is published");
    assert_eq!(record.activation_id, outcome.activation_id);
    assert_eq!(
        u64::from(record.original_items + record.derived_items),
        1 + active.len() as u64
    );
    assert!(
        record
            .summary_preview
            .as_ref()
            .is_some_and(|summary| summary
                .text
                .starts_with("## Goal\n\n- compact factual summary\n")),
        "the compaction record serves the summary expansion"
    );

    let completed = host.checkpoint().expect("native compaction completion cut");
    let manual = completed
        .snapshot
        .context
        .manual_compaction
        .as_ref()
        .unwrap();
    assert_eq!(
        manual.request_id.as_ref().unwrap().as_str(),
        "manual-request-435"
    );
    assert!(manual.released);
    assert_eq!(
        completed
            .snapshot
            .context
            .latest_compaction
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    assert_eq!(
        completed
            .snapshot
            .context
            .projection_head
            .as_ref()
            .unwrap()
            .checkpoint_id,
        outcome.checkpoint_id
    );
    assert_eq!(
        completed
            .snapshot
            .context
            .projection_head
            .as_ref()
            .unwrap()
            .activation_id,
        outcome.activation_id
    );
    assert_eq!(
        runtime.inner.store.load_canonical().unwrap(),
        canonical_before
    );
    assert!(completed.cursor > before_release.cursor);
    crate::scripted_suites::support::audit::assert_primary_input_trace(
        runtime.inner.store.as_ref(),
        &[false],
    );
    runtime
        .submit_inbound(text_content("after manual compaction"))
        .await
        .unwrap();
    within_liveness_guard("next primary settlement", runtime.attempt_settlement(1)).await;
    crate::scripted_suites::support::audit::assert_primary_input_trace(
        runtime.inner.store.as_ref(),
        &[false, true],
    );
    assert_eq!(model.requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn summary_only_manual_compaction_skips_and_publishes_receipt() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, model) = headless_runtime_with_options(
        &dir,
        vec![text_turn_script(
            &serde_json::json!({
                "goal": "x",
                "constraints_and_preferences": ["x"],
                "progress": { "done": ["x"], "in_progress": ["x"], "blocked": ["x"] },
                "key_decisions": ["x"], "next_steps": ["x"], "critical_context": ["x"],
                "retrieval_cues": []
            })
            .to_string(),
        )],
        None,
        None,
        HeadlessRuntimeOptions {
            initial_messages: vec![seed_user("old", &"original historical fact ".repeat(128))],
            ..HeadlessRuntimeOptions::default()
        },
    )
    .await;
    let host = crate::runtime_client::host::RuntimeClientHost::new(
        crate::runtime_client::host::RuntimeClientHostConfig {
            runtime: runtime.clone(),
            replay_limit: None,
        },
    )
    .expect("native client source owner");
    runtime.activate();
    let outcome = committed_view(runtime.compact_context(None, None).await.unwrap());
    assert_eq!(
        runtime.coordinator_active_ids().unwrap(),
        [] as [crate::runtime::identity::MessageId; 0]
    );
    let skipped = runtime
        .compact_context(Some("summary-only".to_owned().try_into().unwrap()), None)
        .await
        .expect("summary-only projection is a no-op");
    assert_eq!(skipped, ManualCompactionOutcome::Skipped);
    host.projection_settled().await;
    let observed = host.checkpoint().unwrap();
    let receipt = observed.snapshot.context.manual_compaction.unwrap();
    assert_eq!(receipt.request_id.unwrap().as_str(), "summary-only");
    assert!(receipt.released && receipt.skipped && receipt.error.is_none());
    assert!(!observed.snapshot.context.compaction_in_progress);
    assert_eq!(observed.snapshot.context.compaction_count, 1);
    assert_eq!(
        runtime
            .inner
            .store
            .projection_head()
            .unwrap()
            .unwrap()
            .candidate
            .checkpoint_id,
        outcome.checkpoint_id
    );
    assert_eq!(model.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_lost_commit_ack_publishes_the_original_receipt_after_owner_release() {
    let directory = tempfile::tempdir().unwrap();
    let conversation = ConversationId::new("conv_01900000-0000-7000-8000-000000000480");
    let sqlite =
        Arc::new(crate::durable::SqliteConversationStore::in_memory(conversation.clone()).unwrap());
    let (runtime, model) = headless_runtime_over_store_with(
        &directory,
        conversation.as_str(),
        sqlite.clone(),
        vec![
            one_turn_script(),
            summary_turn_script("recovered factual summary"),
        ],
        None,
    )
    .await;
    let host = crate::runtime_client::RuntimeClientHost::new(
        crate::runtime_client::RuntimeClientHostConfig {
            runtime: runtime.clone(),
            replay_limit: None,
        },
    )
    .unwrap();
    runtime.activate();
    runtime
        .submit_inbound(text_content(&"important original fact ".repeat(512)))
        .await
        .unwrap();
    await_settled_ledger(&runtime, 0).await;
    host.projection_settled().await;
    let canonical = sqlite.load_canonical().unwrap();
    let before = host.checkpoint().unwrap();
    let (attachment, _) = host
        .attach(crate::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .unwrap();
    let subscription = attachment.subscribe_events(before.cursor).unwrap();
    let gate = Arc::new(Gate::default());
    let _release = gate.arm_scoped();
    runtime
        .inner
        .probe
        .lock()
        .unwrap()
        .get_or_insert_with(CoordinatorProbe::default)
        .manual_compaction_settlement_gate = Some(gate.clone());
    sqlite.arm_compaction_fault_script([
        crate::durable::sqlite::CompactionFaultOperation::AfterCommit,
    ]);
    let requester = runtime.clone();
    let request = tokio::spawn(async move { requester.compact_context(None, None).await });
    gate.wait_entered();
    assert!(runtime.has_manual_compaction());
    assert!(!request.is_finished());
    let original = recovered_manual_receipt(&sqlite, &host);
    gate.release();
    let outcome = committed_view(request.await.unwrap().unwrap());
    assert_eq!(
        outcome.checkpoint_id,
        original.checkpoint.candidate.checkpoint_id
    );
    host.projection_settled().await;
    assert_recovered_manual_publication(&host, &subscription, &before, &original);
    assert_eq!(sqlite.load_canonical().unwrap(), canonical);
    assert_eq!(
        model.requests().len(),
        2,
        "lost acknowledgment never reruns the summary"
    );
    assert_eq!(
        sqlite
            .read_events(None, 64)
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(
                event.event,
                crate::events::types::RuntimeEvent::CompactionCompleted { .. }
            ))
            .count(),
        1
    );
    runtime.shutdown().await.unwrap();
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_exact_fit_includes_default_and_frozen_skill_guidance() {
    fn estimator() -> Arc<dyn TokenEstimator> {
        Arc::new(ClosureTokenEstimator::new(
            |messages, effective_system_prompt, _tools| {
                let conversation = messages
                    .iter()
                    .map(|message| {
                        if matches!(
                            message,
                            crate::model::ModelInputMessage::Derived(derived)
                                if derived.transformations.contains(&crate::model::projected::SemanticTransformation::Summary)
                        ) {
                            10_000
                         } else if matches!(message.as_canonical(), Some(MessageBlock::User(user)) if user.kind == crate::message::types::InboundKind::Context(crate::message::types::ContextKind::NativeEnvironment)) {
                            5_000
                        } else if message.canonical_id().is_some_and(|id| id.as_str() == "recent") {
                            15_000
                        } else {
                            550_000
                        }
                    })
                    .sum::<u64>();
                conversation
                    + u64::from(
                        effective_system_prompt.contains(crate::context::DEFAULT_SYSTEM_PROMPT),
                    ) * 50_000
                    + u64::from(effective_system_prompt.contains("## Skills")) * 400_000
            },
        ))
    }

    fn history() -> Vec<MessageBlock> {
        vec![
            seed_user("oldest", "oldest fact"),
            seed_user("middle", "middle fact"),
            seed_user("recent", "recent fact"),
        ]
    }

    let without_skill = tempfile::tempdir().expect("temp dir");
    let (runtime_without_skill, _) = headless_runtime_with_options(
        &without_skill,
        vec![summary_turn_script("S")],
        None,
        None,
        HeadlessRuntimeOptions {
            estimator: estimator(),
            initial_messages: history(),
            ..HeadlessRuntimeOptions::default()
        },
    )
    .await;
    runtime_without_skill.activate();
    let without_outcome = committed_view(
        runtime_without_skill
            .compact_context(None, None)
            .await
            .expect("one-message retirement fits without Skill guidance"),
    );
    assert_eq!(without_outcome.tokens_before.input_tokens, 1_165_000);
    assert_eq!(without_outcome.estimated_tokens_after, 625_000);
    assert_eq!(
        runtime_without_skill
            .coordinator_active_ids()
            .expect("restored without Skill guidance"),
        vec![
            crate::runtime::identity::MessageId::new("middle"),
            crate::runtime::identity::MessageId::new("recent"),
        ],
        "the retention target keeps the one-message candidate when it truly fits"
    );

    let with_skill = tempfile::tempdir().expect("temp dir");
    let skill = with_skill
        .path()
        .join("workspace/.agents/skills/exact-fit-skill");
    std::fs::create_dir_all(&skill).expect("skill package");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: exact-fit-skill\ndescription: Frozen fit guidance.\n---\n\nInstructions.\n",
    )
    .expect("SKILL.md");
    let (runtime_with_skill, _) = headless_runtime_with_options(
        &with_skill,
        vec![summary_turn_script("S")],
        Some(with_native_read(ToolRegistry::new())),
        None,
        HeadlessRuntimeOptions {
            skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
                skill.parent().unwrap(),
            ),
            estimator: estimator(),
            initial_messages: history(),
            ..HeadlessRuntimeOptions::default()
        },
    )
    .await;
    runtime_with_skill.activate();
    let with_outcome = committed_view(
        runtime_with_skill
            .compact_context(None, None)
            .await
            .expect("a larger retirement span fits with frozen Skill guidance"),
    );
    assert_eq!(with_outcome.tokens_before.input_tokens, 1_565_000);
    assert_eq!(with_outcome.estimated_tokens_after, 475_000);
    assert_eq!(
        runtime_with_skill
            .coordinator_active_ids()
            .expect("restored with Skill guidance"),
        vec![crate::runtime::identity::MessageId::new("recent"),],
        "the frozen catalog makes the one-message candidate fail, so planning retires two"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_manual_compaction_skips_and_keeps_future_admission_available() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, model) = headless_runtime(&dir, vec![one_turn_script()], None, None).await;
    runtime.activate();
    let outcome = runtime
        .compact_context(Some("empty-request".to_owned().try_into().unwrap()), None)
        .await
        .expect("empty context is a successful no-op");
    assert_eq!(outcome, ManualCompactionOutcome::Skipped);
    assert!(runtime.inner.store.projection_head().unwrap().is_none());
    assert_eq!(model.requests(), [] as [crate::model::ModelRequest; 0]);
    assert!(runtime.coordinator_ledger().is_some());
    let events = runtime.inner.store.read_events(None, 32).unwrap().events;
    assert!(
        events
            .iter()
            .any(|event| matches!(event.event, RuntimeEvent::CompactionSkipped { .. }))
    );
    assert!(!events.iter().any(|event| matches!(
        event.event,
        RuntimeEvent::CompactionStarted { .. }
            | RuntimeEvent::CompactionCompleted { .. }
            | RuntimeEvent::CompactionFailed { .. }
    )));
    assert_eq!(
        runtime.compact_context(None, Some("界".repeat(1366))).await,
        Err(ManualCompactionError::InvalidInstructions)
    );
    assert_eq!(
        runtime.compact_context(None, Some("x".repeat(4096))).await,
        Ok(ManualCompactionOutcome::Skipped)
    );
    runtime
        .submit_inbound(text_content("works after rejected compaction"))
        .await
        .expect("accepted after failure");
    let _ = await_settled_ledger(&runtime, 0).await;
    assert!(!runtime.has_current_attempt());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_rejects_a_running_attempt_without_cancelling_it() {
    use crate::model::event::ModelEvent;
    use crate::model::finish::ModelFinishReason;

    let (release_sender, release_receiver) = model_release();
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, model) = headless_runtime(
        &dir,
        vec![vec![
            FakeStep::ParkUntilReleased(release_receiver),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ]],
        None,
        None,
    )
    .await;
    runtime.activate();
    runtime
        .submit_inbound(text_content("keep this attempt running"))
        .await
        .expect("accepted");
    let mut parked = model.parked();
    within_liveness_guard("manual compaction busy model park", async {
        parked.wait_for(|is_parked| *is_parked).await
    })
    .await
    .expect("model park watch remains open");

    assert_eq!(
        runtime.compact_context(None, None).await,
        Err(ManualCompactionError::Busy)
    );
    assert!(runtime.has_current_attempt());
    release_sender.send(true).expect("release provider");
    let _ = await_settled_ledger(&runtime, 0).await;
    assert!(!runtime.has_current_attempt());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_restores_work_on_the_next_primary_request() {
    let dir = tempfile::tempdir().unwrap();
    let (runtime, model) = headless_runtime(
        &dir,
        vec![
            one_turn_script(),
            summary_turn_script("compact factual summary"),
            one_turn_script(),
        ],
        None,
        None,
    )
    .await;
    runtime.activate();
    let settled = runtime.settlement_signal();
    let notification = settled.notified();
    tokio::pin!(notification);
    notification.as_mut().enable();
    runtime
        .submit_inbound(text_content(&"important history ".repeat(512)))
        .await
        .unwrap();
    notification.await;
    let (executor, mut started, release) = GatedBackgroundExecutor::new();
    let executor: Arc<dyn crate::tools::executor::ToolExecutor> = Arc::new(executor);
    let id = commit_background(&runtime, &executor, "call-manual-bg");
    started.wait_for(|b| *b).await.unwrap();
    let outcome = committed_view(runtime.compact_context(None, None).await.unwrap());
    assert_eq!(outcome.generation, 1);
    assert_eq!(model.requests().len(), 2);
    runtime
        .submit_inbound(text_content("after manual compaction"))
        .await
        .unwrap();
    within_liveness_guard("next primary settlement", runtime.attempt_settlement(1)).await;
    assert_eq!(model.requests().len(), 3);
    let job = runtime.background_status(&id).unwrap();
    assert_eq!(
        job.state,
        crate::tools::background::BackgroundLifecycle::Running
    );
    let messages = serde_json::to_string(&model.requests()[2].messages).unwrap();
    release.send_replace(true);
    assert!(
        messages.contains("active after compaction"),
        "manual generation 1, job {} running, third request missing active work: {}",
        job.job_id,
        messages
    );
}
