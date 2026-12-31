---
name: verify-goal-lifecycle
description: Check Goal round accounting when changing admission, adoption or durable recovery.
---

# Verify Goal lifecycle

Run `python3 test-support/verify_lifecycles.py GoalLifecycle` with Java, `TLC_JAR`, `LEAN_BIN` (Lean 4.19.0) and Cargo. Use `--formal-only` to skip native witnesses.

**syncCommit** `c23cfb6153eb39eb8e20c12f56977f9170661dad`

| Model | Rust boundary |
| --- | --- |
| Observe, Commit, Disarm | `crates/rustx-durable/src/sqlite/inbox.rs` checks the expected Goal reference and authorization, then commits the submission, journal and snapshot together. |
| Adopt, Finish, Interrupt | Adoption consumes the pending entry. Both ways of ending the attempt leave the round charged. Interruption also disarms the Goal and advances the revision. |
| Crash, Reopen | `crates/rustx-durable/src/sqlite/inbox/tests/goal_lifecycle.rs` kills a child before and after the transaction commits and retries the same message after reopening. |

TLC uses one Goal, two messages and a two-round budget. Revision zero represents the initial observation. Requests survive crashes as caller knowledge. The model omits budget edits and rearming. Lean assumes atomic admission and stable identities and proves distinctness and conservation over finite histories of arbitrary length.

For a counterexample, compare the expected reference, winning message and round number with the reopened journal and pending row. The race checks the in-memory receipt. A killed process cannot return that receipt. Process death does not test power loss.
