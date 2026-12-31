# Track 2 runtime ownership witnesses

These checks qualify three candidate contracts from #609. All use real runtime operations with controlled timing. They run outside the scored suites. [Recorded attempts](runs.jsonl) include failures before a witness ran.

| Case | Fault signature | Control |
| --- | --- | --- |
| `lock` | After a panic under the state lock, cancellation reports `NoCurrentAttempt` for a parked live attempt. | Without the panic, cancellation succeeds and settles. |
| `reconcile` | A stale ownerless observation retires a live workflow claim to `OutcomeUnknown`. | A fresh probe sees the owner and leaves the claim `Claimed`. |
| `compaction` | A follow-up admission returns `Busy` after the first waiter observes the join. | While settlement is pending, admission must return `Busy`. |

The [scheduler fixture](historical.rs) uses the historical workflow schema and explicitly selects the scheduled workflow in the root profile. The historical compaction request can fail because the fixture lacks a summarizable prefix. Its waiter still has to release the maintenance slot. The port seeds a full history. The probes stop reconciliation before its durable write or stop the reaper just after the join notification. The witness tests the observable result of a competing operation.

## Replay

Run from a full Linux checkout with Rust 1.100.0, GNU time and timeout. The driver keeps a single writer per output directory. The optional case and cell arguments select one build. The default runs all four cells of each case twice after building them.

```sh
p=test-support/benchmark-v2/ownership
out=$(mktemp -d)
python3 -B "$p/check.py"
python3 -B "$p/run.py" "$out" compaction affected
python3 -B "$p/run.py" "$out/full"
```

Only the external test runs. The driver skips compiling unrelated test bodies except for the first historical lock build. The observation must have the expected test ID, exit code and ordered messages twice. The port uses `4866c45d9`. The [discovery patches](discovery.json) describe planned removals. They have not been scored against the full root owner.

## Discarded attempts

A warm-up build was interrupted and an initial reference build was superseded before producing observations. One lock control build hit 1,200 seconds. The next completed control passed twice. Concurrent setup of different witnesses shared a Cargo target and some selectors ran zero tests. The completed replay serializes each build and both invocations, and refuses concurrent use of the same output directory. A redundant compaction job was stopped before execution.

The first historical scheduler builds used `timeout_seconds` on a revision expecting `timeout_ms`. Two subsequent fixtures failed at root admission. None of these setup errors counts as the historical failure. For reconciliation the original fault patch digest is preserved as `original_patch`. Removing a trailing blank context line leaves the same patched Git tree, `65fa0f8129b1662cc1065b189551ce568f229c63`. All setup and command timings include local contention.
