---
name: verify-execution-ownership
description: Verify RustX child foreground shutdown, workflow job isolation and session drain when changing relay or registry ownership.
---

# Verify execution ownership

Run `python3 test-support/verify_lifecycles.py ExecutionOwnership` with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and the repository Rust toolchain. Use `--formal-only` to omit Rust witnesses.

**syncCommit** `17130ef1a2cbe91b4b5210f01b7a154087d7dc42`

## Map a failing trace

- `PrivateShell` permits foreground work without a Job grant. Only the background policy admits `Dispatch`. Lean checks that a foreground-only execution cannot yield a Job. Replay `foreground_child_rejects_job_ipc_and_settles_descendants_without_jobs` against the child relay.
- `Activate` and `Shutdown` represent relay setup, interruption and settlement in `src/runtime/subagent/ipc/jobs.rs`. Foreground work ends with the relay. `child_job_owner` in `src/runtime/subagent/registry/jobs.rs` retains the registry by conversation across activations.
- `Control` represents successful kill authorization through `visible_owners` and `owner_of` in `src/tools/background/jobs.rs`. Only root and the owning conversation can control this job. Lean proves this restriction across arbitrary reactivation counts and conversation IDs. The Rust witness `workflow_agent_controls_only_its_own_job_after_reactivation` also checks listing and output isolation.
- `Drain` closes admission and requests cancellation through `cancel_child_jobs`. `Join` represents successful settlement awaited by `drain_child_jobs` in the registry. `Quiesce` requires foreground release and no pending job. Replay with `activation_shutdown_stops_only_foreground_work_and_session_drain_stops_the_job`.

- `Decide`, `Retry` and `Expire` cover decisions 99 and 100 and the earlier of the ancestor and native deadlines. The durable ownership transaction in `sqlite/schema.rs` captures the initial logical step count. `advance_logical_step_tx` charges only the first physical request of each decision. The Agent Loop permits only a required terminal submission or an ordinary report on the last decision. Lean checks the bound for arbitrary limits, including retry and expiry. Replay `activation_budget_charges_parallel_work_once_and_reserves_the_final_report` and `earlier_ancestor_deadline_caps_the_activation`.

TLC explores one workflow owner, one sibling, one supervised job and a root with repeated serial activations. Dispatch assumes a connected relay. Denied calls leave state unchanged. This safety model considers cancellation-driven settlement and successful drain only. It excludes natural exits, failure diagnostics and crash recovery. Reconcile traces with Rust and rerun mutations and witnesses before advancing the sync commit.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
