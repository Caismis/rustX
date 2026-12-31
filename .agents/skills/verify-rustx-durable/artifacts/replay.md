# Code Mode replay verification

The bounded model checks an admitted script with two sequential calls. The second call starts in a callback caused by the first delivery. Each call can wait for approval before dispatch and for one durable native receipt after dispatch. The controller can crash and reopen twice, including during reconstruction. The model starts after admission and treats a committed terminal batch as absorbing. A crash after commit cannot change the durable state.

## Sync record

Checked against `fd10e8794fd4270ea821feb967d0ccb9be0223f1` after the worker and host changes since #665. The worker sends calls through the host bridge. A parked worker can release its slot while a live host waits for a decision. After process death the approval request remains audit evidence. Recovery cannot use it to start the child or recreate its waiter. The host converts `timeout_seconds` to a duration, and replay derives a deadline from the journal start in milliseconds. The model observes deadline expiry as an event. It does not verify conversion, rounding or wall-clock timing. This model tracks the tool batch transaction in `sqlite/canonical.rs`, separately from `FinalSettlement.tla` and its model turn transaction.

Run `python3 .agents/skills/verify-rustx-durable/model/check_models.py`. TLC 2026.12.27.014309 with one worker generated 1060 states and found 646 distinct states. No property failed. All 18 independent TLC mutations failed their intended property. The two `NoLateStart` mutations remove cancellation and deadline checks separately. The StoreOnce mutation commits the provisional delta after a stop wins. The other mutations cover one property each.

Use the same jar and `STATECHART` as the settlement check in [the skill](../SKILL.md). The replay graph exceeds the 500-state drawing limit. The command writes the property report without a chart.

```bash
base=.agents/skills/verify-rustx-durable
TLA2TOOLS="$HOME/.cache/tla/tla2tools.jar" JAVA="$(command -v java)" \
  "$STATECHART" "$base/model/CodeModeReplay.tla" --config "$base/model/CodeModeReplay.cfg" --out "$(mktemp -d)"
```

## Correspondence

Paths below refer to `src/tools/code_mode`, `crates/rustx-code-mode-worker/src` and `crates/rustx-durable/src/sqlite`. Test names identify executable Rust regressions. The mapping describes their scope and does not imply a complete process-death matrix.

| Property | Transition and implementation | Rust regression |
| --- | --- | --- |
| CommittedFrontier, AcknowledgedCause | Worker `State::issue` assigns the call number. `Bridge::progress` and `Bridge::close` report progress. Host `Run::drive` calls `Replay::checkpoint` before `Children::admit`. `Dispatch` abstracts native start evidence. | `refused_checkpoint_blocks_initial_and_callback_effects`, `terminal_checkpoint_never_admits_unawaited_effects` |
| RecordedDelivery | `JournalDelivery` is the SQLite revision commit in `Replay::delivery`. `Observe` applies a committed answer through `Vm::deliver` and worker `State::read_reply`. Only the observed sequence resets on restart. | `invalid_delivery_order_or_clock_never_releases_a_callback`, `recovered_ready_results_precede_live_dispatch_in_completion_order` |
| ParkPending, NoLostWake | `Children::wait` registers for changes before `Replay::park`. `script::commit_script_transition` checks the expected revision and `wait::pending_wait` inside the write transaction. `Complete` represents the native receipt commit and can occur before, during or after physical release. | `released_vm_replays_race_winner_and_resumes_original_loser_once` |
| ApprovalBeforeStart, ApprovalProgress | `RequestApproval` and `Allow` model a single child in `invocation/leaf.rs`. The host publishes the request before `NativeWait::ready`. `ParkApproval` requires the same attempt and an unresolved request in `wait::pending_wait`. | `child_ask_preserves_a_completed_write_and_never_replays_the_program`, `concurrent_children_wait_independently_and_only_the_approved_one_starts` |
| ApprovalLostOnCrash, NoApprovalReplay | `Crash` loses the live decision. `History::restore` tracks issued children without dispatch or Ready records. `script_approval_requested` detects a previous request for such a child and recovery stops. | `restart_during_a_child_approval_does_not_repeat_a_completed_write`, `approval_does_not_reprepare_an_edit_after_its_target_changes` |
| SingleWorker, SingleController | `Reap` completes after `Vm::release` and `Vm::reap`. `Run::execute` serializes wake and worker acquisition. Reopen loses the old process. Stale revision writes fail in `script::commit_script_transition`. | `release_acknowledges_idle_frontier_without_a_terminal_result`, `two_waiting_workers_get_a_nested_result_or_immediate_capacity_failure` |
| NoLateStart, NoLateWorker | `Stop` represents observed cancellation or expiry. Host `start_worker`, `Run::cancelled`, `Children::enqueue` and `Worker::spawn` guard admission. | `invalid_options_and_parent_cancellation_precede_worker_or_business_start`, `cancellation_at_park_skips_restart_and_settles_original_child` |
| TerminalUnique, TerminalAbsorbs, StoreOnce, EventualHandover | `Candidate` records provisional success. `Commit` abstracts tool batch validation, script retirement, canonical results and the optional Store snapshot in one `append_canonical_batch` transaction. The successful script writes one key. A cancellation or deadline winner discards it, including when the provisional candidate already exists. | `siblings_read_one_snapshot_and_merge_in_canonical_order`, `non_success_or_cancellation_winner_discards_staged_changes`, `t14_t20_atomic_canonical_batch_owns_one_finite_shared_observation_proof` |

## Assumptions and limits

Weak fairness applies only to the disjunction of controller steps. Approval, rejection, native completion, cancellation and deadline expiry are environment events and need never occur. A parked script without a receipt can remain parked forever. TLC checks progress after a wake condition, both receipts or an observed stop. Deadlock checking is disabled because parked and terminal states may legitimately stutter.

The rejection branch models a denial that escapes the script. A script may catch that denial and issue another call. The model excludes that continuation and concurrent approvals. Rust process tests cover those cases.

The model assumes serialized SQLite transactions, one process owner at admission and loss of the old owner on process death. It abstracts replay matching, successful worker acquisition, I/O, native cancellation settling and reaping. It does not prove distributed exclusion, scheduling fairness, parallel Promise ordering, payload identity, resource availability, machine-level crash durability or unbounded liveness. The linearization points are durable commits. Worker release alone changes no logical outcome.

## Physical boundaries outside the model

The model treats one receipt as a value. The writer commits its ordered
chunks and Ready reference together. The SQLite rollback test rejects a
malformed later row without publishing the earlier row.
`chunked_reply_rejects_missing_reordered_and_modified_content` checks
resolution and digest verification. TLC does not model byte corruption.

`script_receipts_survive_process_death` kills a real controller at admission,
issuance, Ready, delivery, candidate and canonical commit. The Ready case
kills it again at delivery. The canonical case tests the next-turn handover
receipt after the model's absorbing commit. The test checks one Attempt,
one tool result, one Store increment, no repeated Write and two requests
including the continuation. `script_dispatch_requires_admission_and_a_known_outcome`
checks the two excluded prefixes before admission and after dispatch evidence
without a recoverable result. Neither prefix authorizes a fresh Write.
