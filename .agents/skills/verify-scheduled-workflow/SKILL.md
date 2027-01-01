---
name: verify-scheduled-workflow
description: Verify scheduled workflow delivery, claim recovery and deletion blockers.
---

# Verify scheduled workflow delivery, claim recovery and deletion blockers

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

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
| SingleClaim | `scheduled_workflow_claim` in `crates/rustx-session/src/sqlite/scheduled_workflow.rs` consumes the accepted state. LoseContact represents interruption after claim. | `scheduler85_claim_is_not_reissued_after_reopen_or_cancellation` |
| NoReplay, NoDispatchAfterLoss | In `src/runtime/workflow/scheduled/executor.rs`, the recovered writer calls `finish_scheduled_start` directly. Only the original writer enters `run_scheduled_start`. | The dispatch mutations allow either a second graph run or a first run after recovery of an unused claim. |
| ProofBeforeSettlement | `scheduled_workflow_effect_settled` supplies physical evidence before `scheduled_workflow_settle` can release capacity. | `scheduler85_missing_native_proof_stays_blocked_until_the_actual_owner_settles` |
| DeletionBlocked | `src/runtime/workflow/scheduled/executor.rs` retains the owner while awaiting proof. Recovery keeps target deletion blocked despite a logical unknown. | `scheduler85_review_unknown_completion_retains_native_capacity_and_deletion_blocker`, `scheduler85_review_settlement_guard_expiry_retains_native_capacity_and_deletion_blocker` |

## Bounds and assumptions

TLC follows one due occurrence, up to two deliveries before acknowledgement, one native effect and an optional loss of contact. DeleteSchedule removes the source definition. DeleteTarget represents session deletion after settlement. Losing contact before dispatch leaves zero effects, so recovery can settle the claim immediately. A release can precede or follow lost contact. No progress assumption forces a missing proof to appear. Drift represents a changed pin before claim. Lean proves that a mismatched revision blocks the claim. The model omits multiple effects and storage errors.

Lean checks retry identity for arbitrary natural-number start IDs and the settlement guard for every positive count of pending physical proofs. It assumes stable receipt lookup and accurate proof counts.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
