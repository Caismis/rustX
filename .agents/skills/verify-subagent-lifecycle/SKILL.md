---
name: verify-subagent-lifecycle
description: "Verify the parent-owned Agent activation lifecycle in rustX. Use for changes to initial creation, sibling task names, resume reservations, durable ownership, start-gate arbitration, captured Agent interrupts, parent drain admission, or physical settlement and recovery."
---

# Verify child Agent ownership and recovery

A child can receive its delegation only once the parent has committed its ownership. An interrupt applies to the activation it captured, and a later activation requires the prior physical owner to release. Breaking these rules could leave unowned work running, stop a replacement activation, or let two activations use the same Agent's resources.

## Run from the repository root

```sh
python3 test-support/verify_lifecycles.py SubagentLifecycle
```

The formal model uses the CI version of TLC and Lean 4.19.0. Set `TLC_JAR` for a jar outside `~/.cache/tla/tla2tools.jar` or `LEAN_BIN` for a Lean executable outside `PATH`. Read every TLC result with pstack's `/statechart` skill using the projection in [SubagentLifecycle.view.mjs](model/SubagentLifecycle.view.mjs). The full passing run exceeds the current chart budget, so use its rule report and the shortest-path chart for a failing mutation. Read a failing trace from the first divergent step and check the corresponding Rust boundary below. If the trace is possible in Rust, report the failure with its event sequence. If a guard or action boundary in the model is wrong, update it to match the observed implementation and rerun the checks.

## Safety checks

| Property | What must hold |
| --- | --- |
| `ExclusiveName`, `ResumeRequiresCreation` | Two siblings cannot claim the same task name. Rolling back initial preparation grants no resume authority. |
| `WaiterBeforeLaunch` | For inline delivery the durable binding for that activation must exist when delegation begins. |
| `StartRequiresOwnership` | The start gate may authorize delegation only after durable ownership for that activation. |
| `CancelledGateSkipsDelegate` | When cancellation wins the mutex cut, the gate resolves without authorizing delegation. |
| `InterruptKeepsCapturedActivation` | Applying an already-bound interrupt can affect only the exact activation it captured, including after a newer activation starts. |
| `ResumeRequiresRelease` | A newer activation can reserve the same Agent only once the earlier activation or reservation has released. |
| `ReleaseRequiresExactProof` | Replayed terminal facts and reservations cannot release the owner without physical proof for that exact activation. |
| `DrainBlocksCreation`, `DrainClosesAdmission` | A draining parent cannot admit another activation until recovery reopens admission. |

TLC also checks `TypeOK`. The mutations include cancellation ignored at gate release, a delayed interrupt resolved against the newest activation, and recovery publishing release from a terminal fact alone. For example, the retargeting counterexample binds an interrupt while the original child runs, observes the original settle, reserves a replacement, then delivers the stale interrupt to that replacement.

Lean proves the release and reservation implications for any activation identity type and any finite trace of the abstract ledger. The proof maintains two facts by induction. Every released activation has exact native proof, and every admitted successor has an exact released predecessor. Mutations that accept an arbitrary activation's proof or receipt invalidate the corresponding inductive step.

## Rust boundaries

**Sync commit** `41ba8462d756daf42d5815a8093c82289d762239`

| Model action | Covered code and boundary |
| --- | --- |
| `PrepareFirst` | `reserve_task_name` in [agents.rs](../../../src/runtime/subagent/registry/agents.rs) serializes sibling claims during `commit_with_capacity_policy`. Check `simultaneous_preparations_cannot_claim_the_same_sibling_name`. |
| `Reserve` | [agents.rs](../../../src/runtime/subagent/registry/agents.rs), `send_message_with_attachments` checks `AgentRecord::unavailable` and the latest terminal physical settlement, obtains a running admission, then installs `ResumeReservation` under the registry mutex. |
| `BeginOwnership`, `CommitOwnership`, `PublishOwnership` | [ownership_commit.rs](../../../src/runtime/subagent/registry/ownership_commit.rs), `commit_with_capacity_policy` checks cancellation in the blocking running-commit section, calls `commit_subagent_ownership`, then publishes the record under the registry mutex. The model lets cancellation interleave after the final check and after the durable write. |
| `BindInterrupt`, `ApplyInterrupt`, `ReleaseGate` | [agents.rs](../../../src/runtime/subagent/registry/agents.rs), `bind_agent`, `select_activation`, `interrupt_bound`, and `settle_captured_agent` retain the selected activation ID. [control.rs](../../../src/runtime/subagent/registry/control.rs), `cancel_at_cut` commits cancellation under the registry mutex. The gate release in [ownership_commit.rs](../../../src/runtime/subagent/registry/ownership_commit.rs) reads that intent while holding the same mutex. [process.rs](../../../src/runtime/subagent/process.rs) resolves the cancelled gate before sending `Delegate`. |
| `CloseAdmission`, `DrainCancel` | [conversation_runtime/drain.rs](../../../src/runtime/conversation_runtime/drain.rs), `begin_drain_internal` closes running admission before it calls [registry/drain.rs](../../../src/runtime/subagent/registry/drain.rs) `cancel_all` for reservations, ownership committers, and live activations. |
| `FinishWithProof` | [settlement.rs](../../../src/runtime/subagent/registry/settlement.rs), `settle_from_driver` and `publish_terminal` apply the live physical settlement result to the terminal fact. [agents.rs](../../../src/runtime/subagent/registry/agents.rs) records proven rollback of a reservation. This step combines the successful live outcome with its release. |
| `CrashAndRestore` | [durable recovery.rs](../../../crates/rustx-durable/src/recovery.rs), `publish_subagent_terminals` terminalizes journaled orphans with an interrupted result. [agents.rs](../../../src/runtime/subagent/registry/agents.rs), `restore_agents` rebuilds obligations from exact ownership, admissions, and consumed allocations. |
| `AcquireExactProof`, `PublishRelease` | [recovery_settlement.rs](../../../src/runtime/subagent/registry/recovery_settlement.rs), `capture_recovery_obligations` and `reconcile_recovered_settlements` pin an activation and Conversation, obtain [physical_recovery.rs](../../../src/runtime/subagent/physical_recovery.rs) `prove` off-lock, commit the exact event where required, then revalidate and release the exact registry obligation. |

Rust witnesses include `reserved_commit_does_not_lock_registry_and_interrupt_captures_exact_reservation`, `cancellation_between_ownership_and_control_publication_is_lossless`, `agent_resume_preserves_identity_and_wait_captures_only_one_activation`, `recovered_physical_receipt_requires_owner_release_and_durable_proof`, and `agent411_resume_reservation_recovery_requires_rollback_containment_proof` under [registry tests](../../../src/runtime/subagent/registry/tests).

The synchronous path binds the script occurrence and child activation in the ownership transaction through `admit_delegation` in [wait.rs](../../../crates/rustx-durable/src/sqlite/wait.rs). Lean checks preservation of the exact waiter across ownership commits. The negative control omits that write before gate release. Check `inline_completion_is_collected_before_the_worker_returns` against the live registry. RecoveryComposition checks the race between detachment and collection.

## Scope

TLC starts with two siblings competing for one name. Lean checks that the second claim preserves the first winner. TLC follows the winner as slot one and explores up to three distinct activations under one parent. It models a single pending bound interrupt, drain and cancellation as separate actions, and crash plus replay as one transition because the old parent's tasks are gone. It models the recovery proof and its publication separately. Consumed but unreserved allocations and durable resume reservations share the rollback recovery state. The model assumes the native validator checks exact identity and holds the required leases through release. Rust witnesses exercise those concrete boundaries.

This model covers the selected admission and release cuts. Its scope excludes name reuse after rollback, unrelated sibling execution, process and SQLite internals, post-launch report delivery, cancellation reasons, and eventual recovery. Run ExecutionOwnership for sibling job controls and WorkflowComposition for shared workflow budgets. A failed or missing proof can keep an activation unavailable indefinitely. The Lean ledger proves the identity argument over its event rules.

Review these mappings when the covered functions change. Advance the sync commit after checking the model against the new code and rerunning the formal checks and affected Rust witnesses. Use pstack's `/maintain-formal-verification-skill` when bringing the skill back in sync.
