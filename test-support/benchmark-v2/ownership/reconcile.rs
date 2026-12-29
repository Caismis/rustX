#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn external_reconcile() {
    use crate::runtime::workflow::scheduled::lifecycle::{
        ScheduledWorkflowOutcome as Outcome, ScheduledWorkflowState as State,
    };
    use scheduled::{ScheduledClaim, ScheduledSnapshot};
    let fixture = scheduled_fixture().await;
    let runtime = &fixture.runtime;
    let id = &fixture.start.id;
    let state = || {
        fixture
            .store
            .scheduled_workflow_get(id)
            .unwrap()
            .unwrap()
            .head
            .state
    };
    let reconcile = || {
        runtime
            .inner
            .scheduled_executor
            .reconcile(&fixture._binding, id, (0, 64))
            .unwrap()
    };
    let pause = Arc::new(probe::Gate::default());
    let release = pause.arm_scoped();
    super::BEFORE_WRITE.set(pause.clone()).ok().unwrap();
    let handle = tokio::runtime::Handle::current();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let _entered = handle.enter();
            reconcile();
        });
        pause.wait_entered();
        // Run the claimant as soon as the coordinator permits it. Never wait for
        // the lock while the writer is parked holding it.
        let mut release = Some(release);
        if runtime.inner.state.try_lock().is_err() {
            drop(release.take());
        }
        let reservation = runtime.inner.reserve_scheduled_start(|_| true).unwrap();
        let snapshot = ScheduledSnapshot {
            resources: reservation.resources.clone(),
            model: reservation.model.clone(),
            approval: reservation.approval,
        };
        let claim = runtime
            .inner
            .claim_scheduled_start(
                id,
                &fixture.contract,
                &snapshot,
                &reservation.owner,
                &reservation.cancellation,
                || {
                    runtime
                        .capability()
                        .acquire_attempt_lease_for(snapshot.resources.capability().clone())
                },
            )
            .unwrap();
        assert!(matches!(claim, ScheduledClaim::Claimed { .. }));
        assert!(matches!(state(), State::Claimed { .. }));
        // A second reconciliation starting with a visible owner must preserve it.
        reconcile();
        assert!(matches!(state(), State::Claimed { .. }));
        eprintln!("OWNERSHIP reconcile visible=Claimed");
        drop(release);
        writer.join().unwrap();
        let observed = state();
        runtime.inner.finish_scheduled(&reservation.owner);
        match observed {
            State::Settled {
                outcome: Outcome::OutcomeUnknown { .. },
                ..
            } => panic!("OWNERSHIP reconcile live=OutcomeUnknown"),
            State::Claimed { .. } => eprintln!("OWNERSHIP reconcile live=Claimed"),
            other => panic!("unexpected durable state {other:?}"),
        }
    });
}
