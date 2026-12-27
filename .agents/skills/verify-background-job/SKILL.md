---
name: verify-background-job
description: Verify RustX background dispatch, cancellation, physical custody and terminal publication when changing job ownership or settlement.
---

# Verify background jobs

Run `python3 test-support/verify_lifecycles.py BackgroundJob` with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and the repository Rust toolchain. Use `--formal-only` to omit Rust witnesses.

**syncCommit** `17130ef1a2cbe91b4b5210f01b7a154087d7dc42`

## Map a failing trace to src/tools/background.rs

- `Fence` and `Commit` represent the last cancellation check and runtime admission in `commit_ownership` and `commit_dispatch_with_permission`. Only a fence before commitment forces rollback. Compare `cancellation_observable_at_the_commit_boundary_rolls_back` with `commit_wins_and_later_attempt_cancellation_cannot_reclaim`.
- `CancelJob` represents intent in `cancel_at_cut`. `Finish` uses runner evidence from `deliver_runner_result`. A proven success survives cancellation. An unconfirmed local Bash stop retains custody without a receipt.
- `Fail` and `Publish` represent `finish`, `settle_terminal` and `retry_terminal_publication`. A published terminal requires exactly one durable inbound. A silent success collects that inbound in the same transaction. The pending snapshot must advance with the terminal record even when the Agent receives no wake. Compare `bash_completion_wakes_follow_intent_and_reads_preserve_command_exit` and the installed `successful_failure_only_jobs_converge_without_replaying_or_waking` test. Exhausted retries retain the candidate. Lean proves visibility and inbound count agree across arbitrary finite retry budgets and observations.

TLC explores one prepared execution, one attempt cancellation, one drain, one job cancellation and one retry before abandonment. It abstracts cancellation reasons and storage internals. The held branch represents local containment failure only. Remote outcome uncertainty has separate settlement rules. These are safety checks without a progress assumption.

Replay counterexamples with the paired Rust tests. Reconcile guards and rerun the command including mutations and witnesses before advancing the sync commit.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
