#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal366_live_interrupt_respects_adopted_revision() {
    use rustx::goal::{GoalControl, GoalMutation, GoalPhase};
    use rustx::runtime::{conversation_runtime::Gate, identity::ConversationId};

    for edit in [false, true] {
        let label = "conv_36600000-0000-7000-8000-000000000001";
        let (_dir, tools, seed) = goal_runtime(label, 3, None);
        let seed = seed.unwrap();
        let capability =
            extension_capability(&tools, tools.extension_tool_plane(), Publication::Published)
                .published()
                .await;
        let model = fake_model(vec![vec![FakeStep::ParkUntilCancelled]]);
        let mut parked = model.parked();
        let composed = conversation_runtime_over_model(&tools, capability, model.clone()).unwrap();
        let runtime = &composed.runtime;
        runtime.activate();
        tokio::time::timeout(Duration::from_secs(10), parked.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        let load = || tools.durable_store().load_goal().unwrap().unwrap();
        let running = load();
        assert_eq!(running.reference.id, seed.reference.id);
        assert_eq!(running.reference.revision, seed.reference.revision + 1);
        assert_eq!(running.phase, GoalPhase::Active);
        assert_eq!(running.autonomous_rounds_consumed, 1);
        assert_eq!(model.requests().len(), 1);
        assert!(model.requests()[0].messages.iter().any(|m| matches!(
            m.as_canonical(), Some(MessageBlock::User(u)) if matches!(u.kind, InboundKind::GoalContinuation(_))
        )));

        let admission = Arc::new(Gate::default());
        let release = admission.arm_scoped();
        runtime.install_admission_gate(admission.clone());
        let exit = Arc::new(Gate::default());
        let resume = exit.arm_scoped();
        runtime.install_residency_probe(None, Some(exit.clone()));
        if edit {
            runtime
                .control_goal(GoalControl::Mutate {
                    expected: running.reference.clone(),
                    mutation: GoalMutation::Edit {
                        objective: "Verify the revised objective".into(),
                    },
                })
                .unwrap();
        }
        let before = load();
        assert_eq!(before.reference.id, running.reference.id);
        assert_eq!(
            before.reference.revision,
            running.reference.revision + u64::from(edit)
        );
        assert_eq!(before.phase, GoalPhase::Active);
        assert_eq!(before.autonomous_rounds_consumed, 1);
        let attempt = AttemptId::for_conversation(&ConversationId::new(label), 0);
        assert_eq!(runtime.cancel_current_attempt(&attempt).unwrap(), attempt);
        let accepted = load();
        tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || exit.wait_entered()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!runtime.has_current_attempt());
        let after = load();
        let requests = model.requests().len();
        eprintln!(
            "goal366 edit={edit} cancelled={attempt:?} settled=true requests={requests} id={} adopted={} before={} accepted={:?}@{} settled_goal={:?}@{} rounds={}",
            running.reference.id,
            running.reference.revision,
            before.reference.revision,
            accepted.phase,
            accepted.reference.revision,
            after.phase,
            after.reference.revision,
            after.autonomous_rounds_consumed
        );
        let mut shutdown = Box::pin(runtime.shutdown());
        assert!(futures_util::poll!(&mut shutdown).is_pending());
        drop(resume);
        drop(release);
        shutdown.await.unwrap();

        assert_eq!(requests, 1);
        assert_eq!(accepted, after);
        assert_eq!(after.autonomous_rounds_consumed, 1);
        if edit {
            assert_eq!(after, before);
        } else {
            assert_eq!(after.reference.id, before.reference.id);
            assert_eq!(after.reference.revision, before.reference.revision + 1);
            assert_eq!(after.phase, GoalPhase::Paused);
        }
    }
}
