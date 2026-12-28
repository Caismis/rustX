# rustX Verification Implementation Design v2.0

[Plan](rustx-verification-plan.md) · [Interactive matrix](rustx-verification-matrix.html) · [Static matrix](rustx-verification-matrix.png)

The matrix assigns work across 32 module groups. This design describes how to implement those assignments against the source layout at `37dc3e658`. Paths below are repository-relative. The existing checks remain in force during integration.

## Start at the production owner

Keep properties beside the behavior they describe. Put reusable execution support in the existing test fixtures. A production change needs new verification code only for a new expectation, an uncovered input or an observation the current harness cannot make.

| Part | Owner responsibility | Example for Goal |
|---|---|---|
| Production | Implement the decision once and expose its real result. | `crates/rustx-types/src/goal_lifecycle.rs` implements `transition`. SQLite calls it from `crates/rustx-durable/src/sqlite/inbox.rs`. |
| Properties | State approved admission, success and refusal rules independently of the implementation. | A budget edit cannot erase consumed rounds. A stale reference cannot charge a round. An exhausted Goal cannot continue. |
| Harness | Generate requests, execute them and pass observations to those properties. | Obtain current references from committed snapshots. Retain older references for stale writes. Charge rounds through `accept_goal_round`. |

Reuse the suite boundaries in [tests/README.md](../../tests/README.md). Keep `scripted_suites::`, `boundary_suites::` and `local_runtime::session_runtime_manager::tests::` in their current owners. Preserve private access. Keep instrumentation out of default builds.

## L3 — generated checks

Choose the simplest entry that exercises the required behavior. Use separate entry points for property tests and fuzzing. Ordinary tests can replay a minimized failure without invoking a search engine.

| Entry | Implementation | Example |
|---|---|---|
| Direct call | Enumerate finite products with the standard library. Use Proptest for wider Rust domains and fast-check for TypeScript. | Traverse `ExecutionStateMachine` from its initial state. Try every operation at each reachable state, including both `model_finished` outcomes. At the baseline, eight pairs succeed and 22 refuse. Check each outcome and unchanged state on refusal. |
| Stateful sequence | Choose actions using real observations. Generate valid and stale handles, retries and replacement identities. Preserve dependencies during shrinking. | Create a Fleet, join, post, dispatch, stop, restart and retry an earlier delivery. Vary the order around the stop and inspect durable recipients. |
| Controlled event or fault plan | Generate completion orders, cancellation points, chunk boundaries or failure locations. Drive existing Tokio gates, real processes, storage or browser fixtures. | Use `tests/support/fake.rs` parking controls and `src/agent/execution/test_sync.rs` to release tools in different orders. Capture physical results, journal order and `FakeModel::requests()`. |
| Standalone fuzz target | Use cargo-fuzz on bounded byte inputs to the production parser. Retain small corpus seeds for rare valid structures. | Split a multibyte scalar across reads and end the stream at every prefix. Compare incremental text with whole-buffer decoding. |

### Growing the input space

- Derive the list of operations from production enums where possible. Use exhaustive matches for domain-specific constructors. A new variant or field should either inherit generation or force an explicit choice. An empty string or zero from a default constructor may exercise only rejection.
- For `GoalMutation`, include zero, one, maximum, the consumed count and its neighbors. Include 8,192 and 8,193 UTF-8 bytes. Distinguish constructed snapshots from histories that reached consumption through the store. Exercise acceptance, refusal and idempotent replay.
- For asynchronous plans, save external inputs, the actual release order, fault location and relevant identities with the failing seed. A Tokio seed alone cannot reproduce external scheduling. Preserve real cancellation, executor and persistence paths.
- For clients, generate event streams, widths and labels. Discover controls by accessible role and check required actions against the approved interface. A missing button cannot be discovered by traversing the rendered tree alone. Keep keyboard, visual and real browser checks in their existing suites.

### Independent comparisons

Use metamorphic and differential checks as ordinary assertions. For independent tools with fixed results and no interruption, permuting completion order must preserve the next request’s call–result identities and source order. For the numeric protocol, compare Rust and TypeScript outputs and check negative zero against the wire rule independently. Both implementations could share a mistake. For image intersection, check the exact minimum in every field as well as symmetry.

### Five fuzzing surfaces

| Surface | Production entry | Observation |
|---|---|---|
| Incremental UTF-8 | `crates/process-supervisor/src/output_text.rs` | Concatenated output, incomplete scalars and EOF |
| Code Mode wire | `crates/rustx-code-mode-protocol/src/wire.rs` | Message identity, frame limits and truncated frame rejection |
| Execution protocol | `crates/execution-protocol/src/transport.rs` | Framing, partial reads and typed termination |
| Text scanning and edits | `crates/confined-fs/src/text.rs`, `crates/text-edit/src/stream.rs` | Exact bytes, offsets, invalid ranges and rejection indices |
| Model adapter response parsing | `crates/rustx-types/src/model/adapter` | Response limits, malformed input and stream termination using local data |

Keep fuzz-only dependencies in a separate Cargo package. Bound allocation and input length before decoding. Replay minimized corpus regressions in ordinary owner tests. Run longer searches on a schedule.

## L4 and L5 — protocols and conformance

Maintain the 25 existing TLA+ and Lean pairs through `test-support/verify_lifecycles.py` and `test-support/formal_checks.py`. Add the following two pairs with the runner’s existing configuration, mutation controls and native witnesses. Keep the two standalone Fleet models under [the Fleet runner](../fleet/verification/check.sh). The resulting inventory is **29 TLA+ models and 27 Lean companions**.

| New pair | TLC state and actions | Lean claim and assumptions | Native evidence |
|---|---|---|---|
| `GoalLifecycle` | Competing references, admission, disarm, adoption, interruption, crash and reopen | Consumption increases once per distinct accepted round and is conserved across replay, assuming stable request identity and atomic admission. | Race connections and kill before and after commit. Reopen and inspect the expected reference, message, consumption, recorded round, journal and receipt. |
| `ExecutionTransport` | Reservation, pairing, replacement, detach, closing, deadline and confirmation | With fresh lane identities, a displaced owner cannot authorize a later transition. Admission generation can remain unchanged. | In `crates/execution-server/src/tests.rs`, recover a genuine pair, close its predecessor late and check successor identity, dispatch and confirmation. Extend witness lookup to the `rustx-execution-server` package. |

### Five automatic trace comparisons

Capture a finite history in the owning test and project it to the named model actions. Preserve identities and causal order. Constrain TLC to follow the observations from `Init` and require a path reaching the final observation. Report the first unmatched prefix. If a required event is absent or the model bound excludes the history, explain the limitation and keep the native assertion. Never count an unexplained mismatch as agreement.

| Protocol | Required mapping |
|---|---|
| `AgentLoop` | Record request authorization, retry kind, accepted cancellation, start and resolution per call. Collapse adjacent ordered commits into one model batch only when no request intervenes. The current model fixes two calls. Keep serial and arbitrary-length batches in native tests. |
| `FleetLanes` | Bind lookup, worker, run, sender, membership, receipt availability and actual acceptance. Distinguish an unavailable lookup from a missing receipt. Writer entry alone cannot establish delivery. |
| `BackgroundJob` | Capture executor verdict, first publication, retry and durable receipt or abandonment in `src/tools/background.rs`. Terminal status alone hides skipped retries. |
| `GoalLifecycle` | Join admission, commit, recovery and interruption by Goal reference and message ID. Check the recorded round against the previous consumption plus one. |
| `ExecutionTransport` | Preserve both lane IDs, admission generation, replacement, predecessor close and confirmation owner across reconnects. |

Other models keep their native witnesses or boundary tests. In particular, compare `FinalSettlement` with actual SQLite facts and `FleetDelivery` with actual receipts. A process kill exercises process recovery. SQLite WAL with `synchronous = NORMAL` does not guarantee that the latest acknowledged commit survives power loss.

### Three Loom targets

Substitute Loom synchronization primitives only in the dedicated test build. Exercise the same production methods and acquisition order. Keep external Tokio, database and OS effects in native tests.

| Target | What to schedule and assert |
|---|---|
| `ProcessSignal` · `crates/process-supervisor/src/signal.rs` | Interleave parent cancellation and child authorization, including yields inside both callbacks. Check shared arbitration and exclude a new grant after cancellation takes effect. |
| `WorkflowOutputLatch` · `src/runtime/workflow.rs` | Race submission and cancellation under the actual latch mutex. Exercise both possible winners across schedules. Check the exact winning value or reason and prohibit overwrites. |
| Subagent resume activity · `src/runtime/subagent/registry/agents.rs` and `interactions.rs` | Interleave reservation, guard release and observation of the atomic count with registry locking. Check that observation cannot declare inactivity while a reservation is held. |

Keep `CancellationSignal` propagation, coordinator ownership of `ForegroundSlot` and background publication in the existing runtime tests. Replacing a wrapper lock cannot establish the behavior of watch channels, joins or mailbox commits.

### Five Verus module groups

Prove the production Rust body. When I/O surrounds a decision, extract a synchronous function that the real caller uses. Keep serialization derives and use external type specifications where needed. State the guarantee independently of the expression under test.

| Module | Production scope | Contract and limits |
|---|---|---|
| Agent Loop | `src/agent/execution/step.rs`, `recovery.rs` | Prove retry precedence, eligibility and bounded increments. Keep tool pairing and order in generated Tokio histories. |
| Goal lifecycle | `crates/rustx-types/src/goal.rs`, `goal_lifecycle.rs` | Prove `can_continue` exactly for Active, Armed and positive remaining budget. Cover numeric Resume and Budget guards, successor overflow and unchanged revisions where required. Preserve the disarm exception. |
| Workflow and scheduler | `src/runtime/workflow/execution.rs` | Prove exact step, agent and model deltas, retry-only model charges and unchanged counters on rejection. Preserve both cancellation observations around admission. |
| Context and compaction | `crates/rustx-types/src/context/coverage.rs`, `src/context/chunks.rs` | Prove compatible coverage coordinates, checked offsets and contiguous cursor movement. Preserve equal-frontier summary reductions. Verify actual source identity and installation with generated histories. |
| Model adapters and images | `crates/rustx-types/src/model/images/budget.rs`, `model/adapter/response_budget.rs` under the same source root | Prove componentwise minima, capacity debit, clamping and cumulative byte arithmetic. Check parsing and stream behavior through execution. |

Use a pinned Verus toolchain and a separate target directory. The local experiment used Verus `0.2026.12.20.7c69201` with Rust `1.100.1` alongside the project’s `1.100.0`. Verify the selected crate roots with `--no-cheating` and run ordinary Rust builds too. Review the stated postconditions and external assumptions. A successful dependency proof says nothing about an omitted application function.

## CI implementation

1. **Preserve the baseline.** Use `.github/scripts/verification.py`, the existing Rust and browser reports and `.github/workflows/ci.yml`. Compare FAST and FULL selections and durations on the same revision. Explicitly identify suspended macOS lanes. Linux results cannot establish macOS behavior.
2. **Integrate the checks.** Add deterministic enumeration, bounded property runs and saved regressions to their owner suites. Run wider generated histories, paired protocol checks, finite trace comparisons, Loom and Verus in FULL. Invoke the standalone Fleet runner for its protocol checks. Keep longer fuzz searches scheduled. Compare behavior, wall time and runner minutes before replacing examples.
3. **Enforce and consolidate.** Update `selected_jobs`, workflow `needs` and `verification.py gate` together. Keep `Merge verification` as the required result. Exercise existing gate tests for missing jobs and stale revisions. A scheduled run cannot satisfy a required check for another commit. Restore the original check if a replacement loses behavior.

Remove a hand-written permutation only when the replacement exercises the same relevant contexts, checks the same effects and retains the environment that matters. Keep unique diagnostics, independent examples and historical failures. For example, generated permission combinations can replace repeated policy rows. The test that observes zero executor starts after denial remains necessary.
