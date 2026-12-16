---
name: verify-session-retirement
description: Verify RustX session deletion across active owners when changing runtime ownership, retirement or recovery.
---

# Verify session deletion across active owners

Run `python3 test-support/verify_lifecycles.py SessionRetirement` from the repository root with Java, TLC, Lean 4.19.0 and Cargo. Set `TLC_JAR` and `LEAN_BIN` for nonstandard installations. Add `--formal-only` to skip the Rust witnesses.

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

| Transition | Implementation |
| --- | --- |
| Load, Fence | `delete_session` in `src/local_runtime/session_runtime_manager/sessions.rs` fences the registry before closing existing admission. Check `deletion_fence_before_load_prevents_allocation_acquisition`. |
| Admit, CloseRuntime, Cancel | `begin_drain_internal` in `src/runtime/conversation_runtime/drain.rs` closes running admission, initiates cancellation and captures owners. A loaded writer can admit work before that cut. Child jobs can outlive the workflow child. |
| Settle, ReleaseWriter | `drain_to_quiescence` waits for foreground, auxiliary, child and background settlement and rechecks admissions. Check `runtime_shutdown_waits_for_workflow_child_native_quiescence` and `deletion_retirement_failure_retains_writer_slot_and_session_fence`. |
| CommitDeletion | `commit_delete` in `src/local_runtime/session/deletion.rs` publishes catalog visibility. Run RecoveryComposition for durability and restart. |

One writer has one opportunity per owner kind, including a promoted shell and BTW. Admission stands for acquiring an obligation, even when work starts later. The foreground cancellation is part of runtime closure. Other owners can receive cancellation independently. Bash promotion requires a live turn at the handoff in `src/tools/background.rs` and leaves a separate obligation after that turn exits. A join represents positive physical evidence. Lean proves over finite traces with arbitrary identities that every initial obligation needs its own join before release.

Weak fairness of Progress assumes cooperative settlement, a valid revision and successful catalog operations. Failure can leave a real writer fenced indefinitely. Check the last missing owner in a trace before changing the release guard.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
