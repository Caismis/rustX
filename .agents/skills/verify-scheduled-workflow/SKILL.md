---
name: verify-scheduled-workflow
description: Verify scheduled workflow delivery, cold claim recovery without replay, retry deadlines and deletion blockers.
---

# Verify scheduled workflow delivery, claim recovery and deletion blockers

**syncCommit** `b9d174bd9b9fb4488892d91e5df43b64be76d1dd`

## Run

From the repository root with Java, TLC, Lean 4.19.0 and the Rust toolchain, run

```sh
python3 test-support/verify_lifecycles.py ScheduledWorkflow
```

Set `TLC_JAR` and `LEAN_BIN` for nonstandard installations. Use `--formal-only` to skip the Rust witnesses. The runner checks [TLC](model/ScheduledWorkflow.tla) with [these rules](model/ScheduledWorkflow.cfg), audits [Lean](model/ScheduledWorkflow.lean) and requires each [mutation](model/mutations.json) to fail at its named check.

## Trace a counterexample

Compare the first divergent step with the corresponding Rust witness. Reproduce the ordering in Rust before reporting a defect. If Rust rules out the trace, refine the transition and rerun both checks before advancing the sync commit.

| Rule | Rust boundary | Witness |
| --- | --- | --- |
| RevalidatePin | Reconstruct compares the resolved limits, role and source identities before claim. | `scheduled_workflow_revalidates_effective_timeout_and_role`, `scheduled_claim_retains_original_expiry`, `scheduled_workflow_source_identity_excludes_native_credential_values` |
| StableDelivery | `admit_scheduled_target` reuses an accepted start on receipt retry. Scheduler acknowledgement permits schedule deletion while the target keeps its start. | `workflow_admission_requires_the_resolved_target_and_retries_keep_the_original_start`, `scheduled_values_survive_reopen_claim_execution_and_return_recovery` |
| SingleClaim | `scheduled_workflow_claim` in `crates/rustx-durable/src/sqlite/scheduled_workflow.rs` consumes the accepted state. LoseContact represents interruption after claim. | `scheduler85_claim_is_not_reissued_after_reopen_or_cancellation` |
| ColdRecovery, RecoverySettles | `dispatch_schedule` in `src/local_runtime/session_runtime_manager/schedule_driver.rs` must wake a claimed workflow through `activate_scheduled_target`. The cold target check in `lifecycle.rs` must admit the trigger. `ScheduledExecutor::admit_next` recovers the claim and waits for physical proof. | `scheduler85_reopened_claim_retires_without_executing_the_graph` |
| RetrySurvivesRestart, NoEarlyRetry, DueRetry | `scheduled_workflow_wait` saves `Accepted.retry_after`. After restart, `admit_next` and `RuntimeInner::reserve_scheduled_start` must honor it before preparation. | `scheduler85_reopened_wait_respects_retry_after_and_wakes_without_a_driver` |
| NoReplay, NoDispatchAfterLoss | In `src/runtime/workflow/scheduled/executor.rs`, the recovered writer calls `finish_scheduled_start` directly. Only the original writer enters `run_scheduled_start`. | The dispatch mutations allow either a second graph run or a first run after recovery of an unused claim. |
| ProofBeforeSettlement | `scheduled_workflow_effect_settled` supplies physical evidence before `scheduled_workflow_settle` can release capacity. | `scheduler85_missing_native_proof_stays_blocked_until_the_actual_owner_settles` |
| DeletionBlocked | `src/runtime/workflow/scheduled/executor.rs` retains the owner while awaiting proof. Recovery keeps target deletion blocked despite a logical unknown. | `scheduler85_review_unknown_completion_retains_native_capacity_and_deletion_blocker`, `scheduler85_review_settlement_guard_expiry_retains_native_capacity_and_deletion_blocker` |

## Bounds and assumptions

TLC follows one occurrence, up to two deliveries before acknowledgement, one deferred start with a restart, one native effect and an optional loss of contact. DeleteSchedule removes the source definition. The dispatch record survives. DeleteTarget represents session deletion after settlement. Drift changes the pin before claim. The model omits multiple effects and storage errors.

Weak fairness applies to continuously enabled driver and executor steps. It assumes a running driver, a valid target and available admission capacity. Losing contact leaves a cold claim. The driver must inspect and activate it before the executor can recover it as unknown. A claim lost before dispatch has no effect to release. Physical release can occur before or after loss, or never. Missing proof keeps settlement and deletion blocked.

TLC distinguishes absent, future and due retry deadlines. Time can reach the deadline before or after restart. Progress to reservation applies once the retry is due. Lean checks the inclusive deadline for arbitrary natural-number timestamps and routes every claimed start to recovery. It also checks retry identity, pin mismatch and the settlement guard for every positive count of pending proofs. It assumes stable receipt lookup and accurate proof counts.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
