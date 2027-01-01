use super::child;
use super::harness::Lab;
use rustx_events::types::{ModelRetryRecovery, RuntimeEvent as Event};
use rustx_model::input::{ModelInputMessage, RequestOnlyModelContext};
use rustx_model::snapshot::ModelRequestOwner;
use rustx_session::work::{Rebuild, Step};

const FAILURE: &str = "after:event:model_request_failed";
const SCHEDULE: &str = "after:event:model_retry_scheduled";
const START: &str = "after:commit_model_turn_start";
const INSTALL: &str = "after:commit_projection";

fn kill(lab: &Lab, scenario: &str, point: &str) {
    let mut host = lab.spawn(scenario, Some(point));
    host.wait_reached(point);
    host.sigkill();
}

fn witness(lab: &Lab, name: &str) {
    let durable = lab.durable();
    let task = durable.task();
    let events = durable.journal();
    let snapshots = durable.request_snapshots();
    let last = snapshots.last().unwrap();
    let same_turn = |id: &rustx_model::snapshot::RequestIdentity| {
        id.attempt_id == last.identity.attempt_id && id.turn == last.identity.turn
    };
    let mut attempts = 0;
    let mut failures = 0;
    let mut schedules = [0; 3];
    let mut installations = 0;
    let mut terminal = None;
    for envelope in events {
        if envelope.attempt_id.as_ref() != Some(&last.identity.attempt_id) {
            continue;
        }
        match envelope.event {
            Event::ModelRequestStarted {
                owner: ModelRequestOwner::Agent { identity },
                ..
            } if same_turn(&identity) => attempts += 1,
            Event::ModelRequestFailed {
                owner: ModelRequestOwner::Agent { identity },
                ..
            } if same_turn(&identity) => failures += 1,
            Event::CompactionCompleted { .. } => installations += 1,
            Event::ModelRetryScheduled { recovery, .. }
                if envelope.turn_id.as_ref() == Some(&last.identity.turn) =>
            {
                schedules[match recovery {
                    ModelRetryRecovery::CorrectiveGeneration => 0,
                    ModelRetryRecovery::ContextOverflowCompact => 1,
                    ModelRetryRecovery::TransientBackoff => 2,
                }] += 1;
            }
            Event::AttemptCompleted { .. } => assert!(terminal.replace("done").is_none()),
            Event::AttemptFailed { .. } => assert!(terminal.replace("failed").is_none()),
            _ => {}
        }
    }
    let phase = match task.as_ref().map(|job| &job.step) {
        Some(Step::Request { .. }) => "request",
        Some(Step::Failed { .. }) => "failed",
        Some(Step::Retry { .. }) => "retry",
        Some(Step::Rebuild { stage, .. }) => match stage {
            Rebuild::Corrective => "corrective",
            Rebuild::Compact(_) => "compact",
            Rebuild::Activate => "activate",
            Rebuild::Prepared => "prepared",
        },
        None => terminal.expect("a closed task has a terminal"),
        other => panic!("{name} {other:?}"),
    };
    let actual = durable
        .store()
        .reconstruct_model_request(&last.request_id)
        .unwrap();
    let hints = actual
        .messages
        .iter()
        .map(|message| match message {
            ModelInputMessage::RequestOnly(RequestOnlyModelContext::RuntimeFeedback { text }) => {
                text.matches("[runtime generation feedback]").count()
            }
            _ => 0,
        })
        .sum::<usize>();
    let [correction, overflow, backoff] = schedules;
    let counts = [
        attempts,
        failures,
        correction,
        installations,
        overflow,
        backoff,
        last.transient_retries,
        last.overflow_retries,
        u32::try_from(hints).unwrap(),
    ];
    let expected = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/crates/rustx-kernel/formal/rebuild.tsv"
    ))
    .lines()
    .find_map(|row| row.strip_prefix(name)?.strip_prefix('\t'))
    .expect("case emitted by Lean");
    let mut fields = expected.split('\t');
    assert_eq!(fields.next(), Some(phase), "{name}");
    assert_eq!(
        counts.as_slice(),
        fields
            .map(|n| n.parse::<u32>().unwrap())
            .collect::<Vec<_>>(),
        "{name}"
    );
    assert_eq!(
        snapshots
            .iter()
            .filter(|snap| same_turn(&snap.identity))
            .count(),
        attempts as usize
    );
    assert_eq!(task, durable.task());
}

#[test]
fn lean_rebuild_corrective_attempts_survive_kills_and_rollback() {
    let rollback = Lab::new();
    kill(
        &rollback,
        child::CORRECTIVE_START,
        "before:model_retry_commit",
    );
    witness(&rollback, "rollback");

    let lab = Lab::new();
    kill(&lab, child::CORRECTIVE_START, SCHEDULE);
    witness(&lab, "corrective");
    kill(&lab, child::ORDINARY_REOPEN, START);
    witness(&lab, "corrected");
    kill(&lab, child::ORDINARY_REOPEN, "after:restart_retry_schedule");
    witness(&lab, "interrupted");
    kill(&lab, child::CORRECTIVE_REPEAT, FAILURE);
    witness(&lab, "repeated");

    let lab = Lab::new();
    kill(&lab, child::CORRECTIVE_START, SCHEDULE);
    kill(&lab, child::CORRECTIVE_REPEAT, FAILURE);
    witness(&lab, "exhausted");
}

fn install(lab: &Lab) {
    kill(lab, child::OVERFLOW_RETRY, FAILURE);
    witness(lab, "compact");
    kill(lab, child::REBUILD_SUMMARY, INSTALL);
    witness(lab, "activate");
}

#[test]
fn lean_rebuild_overflow_commits_once_across_three_restarts() {
    let lab = Lab::new();
    install(&lab);
    kill(&lab, child::ORDINARY_REOPEN, SCHEDULE);
    witness(&lab, "prepared");
    kill(&lab, child::ORDINARY_REOPEN, START);
    witness(&lab, "compacted");
}

#[test]
fn lean_rebuild_no_progress_exhausts_the_same_attempt() {
    let lab = Lab::new();
    install(&lab);
    for _ in 0..3 {
        kill(
            &lab,
            child::ORDINARY_REOPEN,
            "before:event:model_retry_scheduled",
        );
    }
    let mut host = lab.spawn(child::RESUME_IDLE, None);
    host.wait_note("idle");
    host.sigkill();
    witness(&lab, "limit");
}

#[test]
fn lean_rebuild_combined_failure_retains_the_correction_after_compaction() {
    let lab = Lab::new();
    kill(&lab, child::REBUILD_COMBINED, SCHEDULE);
    kill(&lab, child::REBUILD_OVERFLOW, FAILURE);
    kill(&lab, child::REBUILD_SUMMARY, INSTALL);
    kill(&lab, child::ORDINARY_REOPEN, SCHEDULE);
    let mut host = lab.spawn(child::RESUME_STOP_SETTLED, None);
    host.wait_note("stop-settled");
    host.sigkill();
    witness(&lab, "combined");
}
