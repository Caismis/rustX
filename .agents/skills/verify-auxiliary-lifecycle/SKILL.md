---
name: verify-auxiliary-lifecycle
description: "Check RustX BTW temporary results, dispatch, cancellation, parent close and primary isolation when changing auxiliary execution."
---

# Verify auxiliary lifecycle

Run `python3 test-support/verify_lifecycles.py AuxiliaryLifecycle` from the repository root with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and Cargo. Add `--formal-only` to skip Rust witnesses and the BTW sidebar suite. The full run requires pnpm and installed web-console dependencies.

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

| Model | Rust boundary under src/runtime/auxiliary |
| --- | --- |
| Stop, Grant, StopWins | `executor.rs` grant_dispatch and active_grant arbitrate with cancellation and parent close. An earlier grant permits adapter entry even after a stop signal. |
| Join, Retire, PhysicalRelease, StopSettles | Stream exit in `stream.rs` precedes owner release in `executor.rs`. wait_closed waits for admitted work. |
| Publish, Discard, TemporaryResult | `external.rs` publishes an admitted result in `settled` before `executor.rs` drops the permit and admission. `delivery.rs` complete and discard arbitrate temporary result availability by Call ID. Late completion cannot restore a discarded result. |
| RequestClose, FinishClose, CloseWaitsForRetirement, CloseCompletes | `executor.rs` waits for child removal in `wait_closed` and call removal in `drain`. `readable_btw_result_does_not_release_native_drain` reads a result while the resource release gate holds drain pending. |
| PrimaryIsolation | The native BTW witness in `tests/scripted/runtime_client/auxiliary.rs` parks the primary tool across the auxiliary call and checks its continuation. |

TLC explores one admitted call, one provider attempt, optional cancellation and independent parent closure and one discard. Availability represents a terminal result, including cancellation. The primary continuation remains parked. Detaching an observer leaves native ownership unchanged and is abstracted as stuttering. Weak fairness assumes cooperative provider exit and successful settlement. Retries, expiry timers, billing and journal failures are outside the state space.

Lean proves that admissions equal joined calls plus held permits for arbitrary finite scope histories, including releases after closure. The proof assumes each release follows a join. TLC checks the ordering for the single call.

For a failure, compare the trace with the executor's dispatch gate, provider drop and result delivery. Use the native witnesses on both sides of the gate before adjusting a guard.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
