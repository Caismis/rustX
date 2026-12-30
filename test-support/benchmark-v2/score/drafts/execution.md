# #718 `execution` discovery patch

Case: public.tsv #718, owners `root,execution`, affected `765c11f76`, reference `5f22d6118`.
Fault: `test-support/study/client/718.patch` (old pair rejection in `with_connection_slot`).
Both patches touch only `src/local_runtime/session_runtime_manager/execution.rs`.

| File | Applies to | sha256 |
| --- | --- | --- |
| `execution.discovery.patch` | combined arm | `23d7f4c99cb296b6be4131052a537bc16da581e2397d05af87f672c3c966ffad` |
| `execution.discovery.base.patch` | base arm, which lacks the v2 property | `e76bf58bf09db590559c9fa8cf56d0a48d0246f5f15e018bb4d3bfb00dbbfa39` |

The combined-arm patch makes the base-arm changes below and also withholds part of the v2 property.

## Removed / restored IDs (prefix `local_runtime::session_runtime_manager::execution::tests::`)

Removed (all added by `5f22d6118` in execution.rs hunk `@@ -7085,10 +7267,122 @@` / `@@ -7112,6 +7406,38 @@`, PORT lines 7386-7557):
- `metadata_page_uses_only_the_time_remaining_after_resume`: fix's shared resume+page deadline (`with_connection_until`, `exchange_machine_until`).
- `context_resume_shares_the_read_deadline`: same deadline plumbing, asserts a `ResumeContext` frame.
- `context_resume_rechecks_cancellation_after_acknowledgement`: fix's post-resume cancellation recheck, asserts `ResumeContext`.
- `expired_page_retires_the_pair_and_next_read_resumes_the_same_context`: the fix replaced the parent test with this one; its tail asserts `ResumeContext{session, generation, workspace}` then the next read, the exact contract the fault breaks.
- Helper `recovering_context` (only used by the first three).

Restored: `an_expired_page_deadline_times_out_and_retires_the_connection`, copied verbatim from `765c11f76` execution.rs:7088-7114 (TimedOut, Detached, wire closed; no next read). This matches plan.md line 6: "replaces the last four fix tests with the parent's expired-page test".

Partly withheld on the combined arm: `session_reads_preserve_identity_after_expiry_and_reconnect` (v2 L3 property added by `f6cbade13`, PORT :4786). Its `Expire` and `Reconnect` requests replay an expired page or a detached pair and then read again on the same endpoint, asserting `next.with_live_control_lane(&old, || ()).is_none()`. That is the tail of the removed `expired_page_retires_the_pair_and_next_read_resumes_the_same_context` and the qualification witness, so it is a later equivalent. The patch removes both requests and the `FileRequest` enum. The property keeps its name and its `Read` behavior: each request reads, reads again through a fresh endpoint, and checks the session identity, generation, pair and endpoint.

Kept and scored: `a_refused_page_admission_writes_no_frame_and_keeps_the_connection` (PORT :7353), `the_endpoint_dispatches_one_bounded_read_for_its_own_session` (PORT :5186), both present at the parent.

## Not withheld (decision, with reasons)
- `crates/execution-client/tests/support/machine_contract.rs`: the fix only adds the new `deadline` argument to `resume_context`. Reverting it would not compile. No assertion changed.
- Fix helpers `scripted_context_with_recovery` and `pair_scripted_peer` (PORT :5494, :5586) stay. `scripted_context` and `admit_scripted_peer` delegate to them, and the plan uses them for the witness (`test-support/study/client/resume.rs`). They assert nothing about resume.
- Tests the fix added for workspace settlement: `local_machine_startup_waits_for_the_previous_supervisors_proof`, `local_machine_concurrent_waiters_share_one_handshake_window`, `detached_local_machine_reconnects_under_its_existing_fence`, `local_machine_replacement_joins_terminal_client_settlement`. Full owners run them. They stay because none of them reaches the faulted `else` branch in `with_connection_slot`: they exercise the workspace machine's settlement and fence, not a session context whose pair changed.
- `tests/process/app_server.rs` (the `RecoveryFence::require_session_settled` assertion moved by the fix): process integration is outside the selectors, and it concerns the restart fence.

## Leakage
- No other compiled test at PORT sends or expects `MachineRequest::ResumeContext` through the endpoint. `tests/scripted/app_server/protocol/environment/detach.rs:42` only tolerates the frame. `crates/execution-client/src/machine.rs:489` is production. Grep: `git grep -n "ResumeContext\|resume_context" 4866c45d9 -- crates/execution-client src tests`.
- The process tests in `tests/process/app_server.rs` near :7750 still run local exec after detach and could indirectly need resume. They are outside the selectors.
- Public replay cannot rule out other leakage.

## Build hygiene
`cargo test --all-features --locked --no-run --lib -p rustx` on the combined-arm fault tree `05e8a2dacbb1` builds. Its only warning, an unused `deadline` in `with_connection_slot`, comes from the fault patch, not from the withholding.

CI runs `cargo clippy --workspace --all-targets -- -D warnings` (ci.yml:235, 238). No helper becomes unused: `scripted_context_with_recovery`, `pair_scripted_peer`, `machine_owner`, `answer_lines`, `detach_live_pair_for_test`, `with_live_control_lane`, `read_page_admitted` and `wait_for_connection_cancellable` all keep other callers in both arms after the property loses its `Expire` and `Reconnect` requests. `ExecutionTestHooks::page_timeout` is now never written in tests, but production still reads it (:1991). `dead_code` does not warn on a field that is read. No `#[allow]` was added.

## Apply checks
`cells.py plan --cases execution --modes discovery` builds all four cells, which applies each patch to its arm and confirms that the fault survives the withholding.
