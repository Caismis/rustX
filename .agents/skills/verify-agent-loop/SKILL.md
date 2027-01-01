---
name: verify-agent-loop
description: "Verify rustX Agent Loop request-start cancellation, retry limits, tool-result handover, and terminal settlement. Use when changing execution state transitions, model retries, tool batch ordering, or cancellation checkpoints."
---

# Verify the Agent Loop

Run from the repository root with Java 21, Lean 4.19.0, the Cargo toolchain used by the repository, and a TLC jar. The runner reads `LEAN_BIN` (default `lean`) and `TLC_JAR` (default `~/.cache/tla/tla2tools.jar`). The model was checked with TLC 2026.12.27.014309 (rev 52a6ba2).

```sh
python3 test-support/verify_lifecycles.py AgentLoop
```

Add `--formal-only` for the model, proof, and mutations. The full command also runs Rust witnesses for both sides of the cancellation/start gate, cancellation during a tool batch, ordered tool continuation, mixed retry budgets, and malformed-tool exhaustion. The proof audit accepts only the usual Lean kernel axioms reported by the runner.

## What the checks establish

| Check | User-facing consequence |
| --- | --- |
| `NoStartAfterCancel`, `DispatchHasStart` | The start gate prevents a request from acquiring a durable start after cancellation wins. A provider dispatch always has a recorded start. |
| `RetryBudget`, `LogicalStepSettles` | Each retry spends its own budget. Under the stated progress assumption, one logical step reaches a turn boundary or exits. |
| `OrderedToolResults`, `BatchBeforeContinuation`, `ToolBatchSettles` | Out-of-order physical results still become one complete canonical batch in call order, including when cancellation interrupts it. Model continuation follows that handover. |
| `MalformedLimitSettles` | A third consecutive malformed tool batch reaches failure after structural settlement instead of starting another logical step. A well-formed batch resets the streak. |
| `CancellationSettles`, `OneTerminal`, `TerminalChoicePersists` | Once cancellation is requested, the modeled attempt reaches a published terminal under the progress assumption. The attempt publishes one terminal event and retains the outcome already selected. |

Lean proves the launch accounting for arbitrary natural-number budgets and all finite prefixes of a logical step. Each committed actual start consumes one authorization. Each classified retry creates one authorization by charging its own budget. Therefore the number of committed primary starts is at most one plus the sum of the caps (six with the current constants).

## Coverage and sync record

**syncCommit** `fd10e8794fd4270ea821feb967d0ccb9be0223f1`

| Model boundary | Rust correspondence |
| --- | --- |
| Attempt admission, execution state and final outcome | `crates/rustx-host/src/agent.rs` (`run`), `src/agent/execution/step.rs` (`run_owned`), `src/agent/execution/terminal.rs` (`settle`, `emit_terminal`) |
| Cancellation and request start | `crates/rustx-host/src/cancellation.rs` (`request_cancel`, `arbitrate_model_turn_start`), `src/agent/execution/start.rs` (`start_model_turn`), `src/agent/execution/stream.rs` (`consume_invocation`, `consume_model_stream`) |
| Logical step and recovery charges | `src/agent/execution.rs` (retry limits), `src/agent/execution/step.rs` (`LogicalStep::begin`, `finish_request`), `src/agent/execution/recovery.rs` (`SemanticGenerationRecovery::authorize`, `start_recovered_model_turn`) |
| Tool acceptance, execution, canonical handover and malformed bound | `src/agent/execution/step.rs` (`complete_turn`, `after_tools`, `count_malformed_tool_batch`), `src/agent/execution/tools.rs` (`execute_tools_staged`, `run_tool_result_observations`), `src/agent/execution/publication.rs` (`publish_tools`) |
| Text output with pending inbound or completion | `src/agent/execution/model_settlement.rs` (`commit_model_output`) and `src/agent/execution/step.rs` (the no-tool cancellation checkpoint in `complete_turn`) |

`CommitFinalOutput` selects completion. The store can publish that completion before the runtime releases its foreground slot. Under the same mailbox lock, `commit_model_output` closes steering for that attempt. A new input now belongs to a successor. The model stops at one attempt. The Rust witness `a_committed_attempt_accepts_the_next_input_before_slot_release` checks that the successor waits for the slot and that a steer naming the completed attempt fails. The cancellation witness `direct_turn_steer_reports_steer_unavailable_non_admission_while_inbound_steer_stays_strict` checks the separate cancellation path.

The exploration tracks one attempt and at most two sibling tool calls per logical step. It reuses per-step state across continuations, so it has no artificial turn cap. It permits continued valid tool calls or inbound indefinitely. The retry caps are three transient, one overflow and one corrective generation per logical step. The malformed streak cap is three. A failed generation, retry preparation, or stream may exit early. Retry timers and compaction are inputs to the preparation boundary.

Weak fairness assumes that continuously enabled execution progress eventually happens. This stands for finite preparation and post-tool observations, a provider stream that yields a decisive outcome or allows cancellation to be observed, cooperative tool settlement, and successful store and journal operations during the modeled handovers. Store failures and crash/recovery have separate authorities. This model covers ordinary attempts with either two runnable foreground siblings or a wholly malformed pair. Workflow control, Stop hooks, native tool-specific dispatch and side effects, and per-item mailbox adoption are outside its scope. The check models the attempt-facing canonical result batch and the next request's start. A tool batch handover may already write `TurnStarted` in Rust. Analogously, native no-tool completion can commit its terminal event before `run_owned` settles. Cancellation after a request start can still allow provider dispatch with a cancelled child signal. Cancellation after the final text checkpoint can lose to successful completion.

## Restart evidence

Run these separately from the AgentLoop command.

```sh
python3 test-support/verify_kernel.py
cargo test --locked -p rustx-session --all-features --lib -- sqlite::work::
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --locked -p rustx --all-features --test conformance -- a_crash_after_request_start_
```

In `crates/rustx-kernel/formal`, compare `Claims.tla` and `Deferred.tla` with `Recovery.lean` for claim limits and cleanup. The kernel runner checks mutations and Lean-generated Rust decision vectors. These checks abstract storage and provider behavior. The AgentLoop witnesses in `tests/boundary/durable/process_death/` cover admission, checkpoint selection, ordered siblings and retry after a crash. Compare the generated cases in `checkpoints.rs` and `rebuild.rs` against the Lean tables in `crates/rustx-kernel/formal`. FULL audits witness names in the shard inventories.

- Trace a live successor and its reopened counterpart through `crates/rustx-host/src/agent.rs` (`run`). Live steps pass their results directly. On reopen, `Task::claim` in `crates/rustx-session/src/claim.rs` materializes the saved step as an `Action` for the same loop. Compare prepared and open batches, then committed and stored results in `src/agent/execution/step.rs`.
- In `claim.rs`, `generation` checks the snapshot owner and uses `Backoff::next` for interrupted retries. Check `disabled_or_spent_retries_leave_no_request_for_the_next_owner` and the two HTTP tests above for frozen input and a changed wire model.
- Follow `DeferredPoll::Waiting` and `DeferredPoll::Fetching` through `generation` and `resume_request` in `src/agent/execution/recovery.rs`. Verify the latest handle, five lost due claims and one cleanup claim for an exhausted parked retry. An interrupted fetch must never resubmit a generation.
- `CallSlot::resume` in `src/agent/execution/tools.rs` reuses committed results. Replaying an unfinished read requires its recorded intent, the same invocation, a currently repeatable read and immediate permission. Check the process-death witnesses for changed approval targets, lost answers, known outcomes and external appends.
- `recovery_reads_the_active_attempt_without_folding_settled_events` measures the test helper `SessionReader::open_work` on a reopened attempt. It requires one returned row and zero scans for that fixture. Production `recovery::attach` reads leases with a separate foreground flag for child sessions.

## Read a result

Use pstack `/statechart` with [the TLA+ model](model/AgentLoop.tla), [the config](model/AgentLoop.cfg), and [the view](model/AgentLoop.view.mjs). Its pinned TLC v1.7.4 works for this model. The full config explores 2,708 states, beyond the chart limit. To draw a smaller explanatory chart, copy the config to a scratch directory and set the transient cap and malformed streak cap to one and the overflow and corrective caps to zero. Keep the full config for verification.

Read the first bad transition in the counterexample in Rust terms. For example, the start-gate mutation admits a request, lets cancellation enter the gate first, then commits a request start anyway. The corresponding scratch Rust mutation removes the signal check inside `arbitrate_model_turn_start`, which `cancellation_before_arbitration_never_commits` detects by panicking inside the start callback. For a new counterexample, replay the schedule at the corresponding Rust frontier. Report it as a product finding if Rust accepts the schedule and violates the same property. If Rust forbids the modeled schedule, correct the model and record the applicable guard.

Use pstack `/maintain-formal-verification-skill` when a covered function changes. Advance `syncCommit` only after reconciling the boundaries above, running the formal checks and mutations, and confirming the Rust witnesses.
