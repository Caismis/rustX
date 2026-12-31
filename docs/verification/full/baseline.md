# Baseline reliability for #757

The [Gate 0 review](https://github.com/Caismis/rustX/issues/757#issuecomment-8172154394) requires consecutive cold and warm FULL passes before any new comparison or Benchmark v2 evaluation. The shared [baseline](https://github.com/Caismis/rustX/commit/6f193671deea43714baa1dfd18e7db1ef6e2543a) starts at `928fbc1d0` and excludes the expanded checks and build reuse on #760. The PR incorporates its fixes. The [comparison generator](../../../test-support/ci_experiment.py) checks baseline ancestry and rejects changes to the regression fixtures in either arm.

## Gate 0 passed on the shared baseline

The [cold run](https://github.com/Caismis/rustX/actions/runs/52444640925/attempts/1) and [warm run](https://github.com/Caismis/rustX/actions/runs/52452657516/attempts/1) each passed on attempt 1. Both used [4b4e3b446](https://github.com/Caismis/rustX/compare/6f193671deea...4b4e3b446f37), a dispatch-only child of the baseline. Only the workflow and its trigger assertions differ. The dispatch names its verdict separately and gives Rust and OCCT isolated cache keys. The expanded PR checks do not participate.

[Job IDs, cache messages and inventory hashes](baseline.json) record the same eight misses cold and eight hits warm. Both runs completed 28 jobs with five planned skips. Each ran 5,824 contracts, 827 boundary tests, 2,066 member and doctest checks, and 917 browser cases with three browser skips. The sorted ID lists have matching SHA-256 digests in each category. The browser report requires a single result per test. The Web log records nine passing Fleet tests. This pair satisfies the prerequisite to start evaluation. It cannot establish a population flake rate or a cost difference.

To audit while artifacts are available, use the [attempt download commands](README.md#inspect-evidence). Check the `Experimental verdict` log for the dispatch SHA. Compare each `Cache Key` and restore message with the recorded job. Exclude uv hits from the Rust and OCCT counts. Use `rust`, `browser` and `libtest` from `test-support/ci_inventory.py` on the two shard inventories, browser report and combined member and client logs. Hash each sorted list as compact ASCII-escaped JSON without a trailing newline.

Two earlier dispatches are excluded. [52439792829](https://github.com/Caismis/rustX/actions/runs/52439792829) hit the 15-minute quality limit during rustdoc after both Clippy passes. `32aa05ae4` gives the job 25 minutes with every step intact. We cancelled [52442148285](https://github.com/Caismis/rustX/actions/runs/52442148285) after the IPC, watcher and guard fixes superseded its revision.

## Failure mechanisms

The hosted failures identify the affected tests. The controlled reproductions below establish local failure mechanisms. The original logs lack the scheduling detail needed to identify every hosted interleaving.

| Reported failure | What established the race | Shared change |
|---|---|---|
| [Chat history](https://github.com/Caismis/rustX/actions/runs/52318864779) | A checkpoint still described the previous settled attempt. Reading the transcript during the next turn failed with `invalid_state`. | `a7380dc89` waits for a different settled attempt ID and the expected answer. |
| [MCP settings](https://github.com/Caismis/rustX/actions/runs/52327475749) | Navigating after the disk write but before the save reply opened a discard dialog. Delaying that reply reproduced the failure. | Keep #761's `aria-busy=false` check. Both delayed runs passed with it. |
| [Workspace removal](https://github.com/Caismis/rustX/actions/runs/52416601695) | A confirmation dialog hid the row while the workspace was still registered. A delayed removal failed three times before the change and passed three times afterwards. | `a7380dc89` requires a successful removal response and a closed dialog before checking the list. |
| [Directory replacement](https://github.com/Caismis/rustX/actions/runs/52371302124) | Moving a replacement into place before the parent registration left only a nonrecursive parent watch. Creating a previously absent target in the same interval restored coverage but failed to notify its subscriber. | `7f88f36f9` rechecks after installing the parent watch. `17d5a2e6e` reports existence changes on each transition. The native test requires a change inside the replacement directory. |
| [Python package save](https://github.com/Caismis/rustX/actions/runs/52345516658) | Keeping a duplicate descriptor open after guard release made the next writer fail with `WouldBlock`. | `d6ebb75c4` explicitly unlocks when the guard drops. A competing writer must still fail during ownership. |
| [Inherited agent names](https://github.com/Caismis/rustX/actions/runs/52318684026) | Holding publication after driver exit made a wait fail with `Settlement` even though the selected activation succeeded. | `da583e259` lets a waiter follow the captured activation through publication. Interrupt and message admission still reject a closed receiver. |
| [Fleet composer](https://github.com/Caismis/rustX/actions/runs/52355482881) | Delaying the fleet list reply exposed a cleared but disabled composer. The next recipient click had no effect. | `2451e4fda` carries the composer readiness check from `62c978603` into the baseline. |

Two additional failures appeared while running the original member suites from restored artifacts. With an 8 KiB pipe, replying before the worker reached `Idle` blocked both writers. `29516a2a2` drains queued requests and replies in reverse order at the protocol's idle boundaries. Twenty runs each passed with 8 KiB and 64 KiB pipes. A separate mount forced a test executable copy and exposed `ETXTBSY`. `6f193671d` hard-links each relocated guard runner into its own sibling directory, eliminating the writable copy. The guard test and three watcher cases passed 100 consecutive local repetitions each.

## Failures after the search integration

[The first run on `3f6410a53`](https://github.com/Caismis/rustX/actions/runs/52543997399/attempts/1) failed during search setup and MCP cancellation. [The retry](https://github.com/Caismis/rustX/actions/runs/52543997399/attempts/2) failed during catalog drain. Each test passed alone without injected delays. The following Linux reproductions change the order of real operations. They do not establish the exact scheduling on the hosted runners.

| Boundary | Controlled reproduction | Shared fixture repair |
| --- | --- | --- |
| [Search setup](https://github.com/Caismis/rustX/actions/runs/52543997399/job/162584362339) | Delaying the first search journal sync by 350 ms exhausted the interactive 250 ms budget before scanning a row. | Prime the test index with the same five-second setup budget as the recall tests. Keep the completion assertion and the production query budget. |
| [MCP cancellation](https://github.com/Caismis/rustX/actions/runs/52543997399/job/162584362303) | Delay the return from the fixture's stdout write by 25 ms. The caller reads progress and cancels before the sender finishes. The server reads the cancellation but omits its marker. | A cancelled progress send still waits for the request's cancellation token before writing the marker. Other send errors still fail the call. |
| [Cached Python catalog](https://github.com/Caismis/rustX/actions/runs/52543997399/job/162609544237) | During a 180 ms delay before release, drain terminates the Python probe. The old release write reports a broken pipe. | Close the gate socket to release a surviving probe. The test still checks request ownership, listing admission, pending drain, process exit and installed state. |

The repaired tests passed with the same delays. For the catalog case the trace showed the probe exiting on SIGTERM before the delayed socket close completed. The comparison generator checks all three fixtures against the same optimized revision. These local reproductions do not count as matched CI runs.

## Unrepaired transient failures

These failures passed on a fresh run without a change to the test or the code it covers. No controlled reproduction has established their mechanism, so the tests stay unchanged.

| Reported failure | Observation | Disposition |
| --- | --- | --- |
| [Long reply hand-off](https://github.com/Caismis/rustX/actions/runs/52666282272/job/162989784414) on `a0cd879b3`, attempt 1 | `chat-flow.spec.ts:143` failed its final check at line 160 after settlement: the last line's bottom edge was `534.015625` instead of `534`, a 1/64 px shift. The other 171 tests on browser shard 5/6 passed. | The fresh [run on `ef04e26c1`](https://github.com/Caismis/rustX/actions/runs/52671588115) passed it with every other browser test. `web-console/` is identical at both revisions. |
| [Child history at 390 px](https://github.com/Caismis/rustX/actions/runs/52899873187/job/163774764708) on `a3504873b`, attempt 1 | `child-navigation.spec.ts:3` at width 390 hit its 120 s timeout clicking `Load earlier`: the button kept detaching from the DOM while a long response re-rendered above it. That commit's refreshed shard weights had moved the test to browser shard 2/6, where the other 158 tests passed. | Attempt 2 of the same run passed it with every other browser test. `web-console/` source is identical to the green [run on `137709673`](https://github.com/Caismis/rustX/actions/runs/52894111684); only `web-console/test/e2e/shard-weights.json` changed. |

## Reproduce the regression checks

Run these commands from the shared baseline with its pinned Rust toolchain. The watcher tests use the execution client binary target. The Python guard test uses the library target.

```sh
python3 test-support/prepare_native_tests.py -- cargo test --locked --all-features -p rustx-execution-client --lib --bins --no-run
cargo test --locked --all-features -p rustx-execution-client --lib --bins
cargo test --locked --all-features -p rustx-code-mode-worker --test ipc
cargo test --locked --all-features -p rustx --lib runtime::subagent::
python3 test-support/verify_lifecycles.py SubagentLifecycle
```

The subagent model checks settlement and recovery. The Rust hook test covers the interval between driver exit and publication. For the Web checks, use the repository's Web Console setup, run `pnpm exec vitest run test/fleet.test.tsx` and run the `chat`, `integrations` and `workspace-picker` specs with the native stack.
