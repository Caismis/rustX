        "witness_same" | "witness_stale" => {
            use crate::runtime::conversation_runtime::Gate;
            use crate::goal::{GoalControl, GoalMutation};
            let child = Child::require(root, vec![vec![FakeStep::ParkUntilCancelled]], false, true).await;
            child.wait_model_parked().await;
            let rt = child.runtime();
            let id = crate::runtime::identity::AttemptId::for_conversation(rt.conversation_id(), rt.recovery().next_attempt_ordinal());
            let gate = Arc::new(Gate::default());
            let _hold = gate.arm_scoped();
            rt.install_residency_probe(None, Some(gate.clone()));
            if scenario == "witness_stale" {
                rt.control_goal(GoalControl::Mutate {
                    expected: rt.goal_view().unwrap().unwrap().current.unwrap().reference,
                    mutation: GoalMutation::Edit { objective: "Replacement work".into() },
                }).unwrap();
            }
            rt.cancel_current_attempt(&id).unwrap();
            tokio::task::spawn_blocking(move || gate.wait_entered()).await.unwrap();
            note("settled");
            park_owning(child).await;
        }
