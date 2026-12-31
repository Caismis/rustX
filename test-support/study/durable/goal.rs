#[test]
fn witness366() {
    for stale in [true, false] {
        let lab = Lab::new();
        super::harness::write_runtime_config_with_goal(lab.root());
        let mut first = lab.spawn(child::GOAL_ROUND, Some("after:adopt_pending_batch"));
        first.wait_reached("after:adopt_pending_batch");
        first.sigkill();
        let initial = lab.durable().store().load_goal().unwrap().unwrap();
        assert_eq!(initial.autonomous_rounds_consumed, 1);
        let mut resumed = lab.spawn(if stale { "witness_stale" } else { "witness_same" }, None);
        resumed.wait_note("settled");
        resumed.sigkill();
        let durable = lab.durable();
        let snapshot = durable.store().load_goal().unwrap().unwrap();
        let events = durable.store().read_events(None, 256).unwrap().events;
        assert_eq!(events.iter().filter(|e| matches!(e.event, RuntimeEvent::AttemptCancelled { .. })).count(), 1);
        assert_eq!(events.iter().filter(|e| matches!(e.event, RuntimeEvent::Goal { fact: crate::goal::GoalFact::RoundAdmitted { .. } })).count(), 1);
        assert_eq!(snapshot.autonomous_rounds_consumed, 1);
        eprintln!("stale={stale} phase={:?} charged=1", snapshot.phase);
        assert_eq!(snapshot.phase, if stale { crate::goal::GoalPhase::Active } else { crate::goal::GoalPhase::Paused }, "interrupt authority");
        assert_eq!(snapshot.reference.revision, initial.reference.revision + 1);
    }
}
