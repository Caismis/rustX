---
name: verify-bash-promotion
description: Verify RustX private Bash cancellation, completion and foreground budget handoff when changing shell staging or promotion.
---

# Verify Bash promotion

Run `python3 test-support/verify_lifecycles.py BashPromotion` with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and the repository Rust toolchain. Use `--formal-only` to omit Rust witnesses.

**syncCommit** `17130ef1a2cbe91b4b5210f01b7a154087d7dc42`

## Map a failing trace

- `Budget`, `Cancel`, `Release` and `GoalBusy` follow `drive_private_bash` in `src/tools/native/bash/handoff.rs`. A goal claim leaves the command private after the single promotion attempt.
- `Exit` marks availability of the runner result. The preview window in `PrivateBashStage::adopt` in `src/tools/background.rs` permits exit or attempt cancellation before `commit_dispatch_with_permission`. Either event blocks `Handoff`. Compare `shell_finishing_at_the_threshold_returns_only_its_foreground_exit` and `cancelling_before_transfer_reaps_the_private_shell_without_a_job`.
- Successful handoff preserves the output identity and detaches attempt cancellation. Lean proves the adopted stop signal depends only on job cancellation over any finite history of polls and cancellation signals. Replay a stale first poll using `adopted_stage_still_starts_after_the_retired_attempt_is_cancelled`.

- `DirectOnly` and `LiveGrant` restrict handoff to a direct background-capable call. `Revoke` models loss of eligibility before the commit. A hard expiry triggers `Cancel` and the owner settles the scope. Lean checks the entry, authority and hard expiry together. Compare `hard_deadline_during_promotion_stops_the_private_shell` and `revocation_during_promotion_keeps_the_private_shell_owned`.

TLC explores one staged process, one budget expiration, one attempt cancellation and one exit. Exit can race a stop request. The log denotes identity only. Timing, bytes, actual process reaping and eventual exit are outside this safety model. Rust witnesses cover process and log behavior. Reconcile traces with the implementation and rerun mutations and witnesses before advancing the sync commit.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
