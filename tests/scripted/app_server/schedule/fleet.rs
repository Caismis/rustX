use super::*;
use crate::local_runtime::fleet::{FleetAction, FleetCommand, authority};
use crate::runtime::local_storage::ProductRoot;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_supervision_stays_with_the_scheduled_session_after_stop_and_disband() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 2).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let root = ProductRoot::existing(&f.archive_root).unwrap();
        let supervisor = &f.sessions[0];
        let grant =
            || authority(&root, &supervisor.id, &supervisor.active_conversation_id).unwrap();
        let command = |id: &str, action| {
            f.manager.fleet_command(FleetCommand {
                command_id: id.to_owned(),
                action,
            })
        };
        let fleet_id = command(
            "create",
            FleetAction::Create {
                name: "Review".into(),
                max_active_members: 2,
            },
        )
        .await
        .unwrap()
        .fleet_id;
        for session in &f.sessions {
            command(
                session.id.as_str(),
                FleetAction::Join {
                    fleet_id: fleet_id.clone(),
                    session_id: session.id.clone(),
                    conversation_id: session.active_conversation_id.clone(),
                },
            )
            .await
            .unwrap();
        }
        let revision = || async { f.manager.fleet_list().await.unwrap().remove(0).revision };
        command(
            "start",
            FleetAction::Start {
                fleet_id: fleet_id.clone(),
                expected_revision: revision().await,
            },
        )
        .await
        .unwrap();
        assert!(grant().is_some());
        let mut schedule = create(&f, "review", SessionTarget::ThisSession);
        let ScheduleMutation::Create(definition) = &mut schedule.mutation else {
            unreachable!()
        };
        definition.rrule = definition.rrule.replace("COUNT=1", "COUNT=7");
        definition.prompt = Some(format!(
            "Check Fleet {fleet_id} and your current authority before reviewing tasks."
        ));
        let created = receipt(
            f.manager
                .schedule_command(&supervisor.id, &supervisor.active_node, schedule)
                .await
                .unwrap(),
        );
        command(
            "stop",
            FleetAction::Stop {
                fleet_id: fleet_id.clone(),
                expected_revision: revision().await,
                interrupt: false,
            },
        )
        .await
        .unwrap();
        assert!(grant().is_none());
        clock.add(60 + 2 * 86400);
        let operation = claim_operation(&f, &created);
        let ScheduleOperation::Admit { claim } = &operation else {
            unreachable!()
        };
        assert_eq!(claim.trigger.occurrence_utc, clock.now());
        assert_eq!(claim.target_session_id, supervisor.id);
        command(
            "disband",
            FleetAction::Disband {
                fleet_id,
                expected_revision: revision().await,
            },
        )
        .await
        .unwrap();
        let accepted = admission(
            f.manager
                .schedule_operation(&supervisor.id, &supervisor.active_node, operation)
                .await
                .unwrap(),
        );
        f.manager
            .scheduler
            .acknowledge(&accepted, clock.now())
            .unwrap();
        clock.add(86400);
        assert!(
            f.manager
                .scheduler
                .claim_due(clock.now(), || false)
                .unwrap()
                .is_none()
        );
        assert_eq!(pending(&f, supervisor).await, 1);
        assert_eq!(pending(&f, &f.sessions[1]).await, 0);
        assert!(grant().is_none());
        f.close().await;
    })
    .await;
}
