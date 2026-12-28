# Comparative study for #757

The new Goal checks caught an accepted stale write that passed the original `goal_lifecycle::tests` filter. This finding concerns that filter. Other suites can observe the same transition through SQLite or a client. The independent sample is still sealed under the [baseline protocol](baseline.md).

## Paired public faults

Run the [fault driver](../../test-support/verification_faults.py) from this checkout with Rust 1.100.0 on Linux. The original suite is `c23cfb615`. Revision `bdaf8d0ca` includes the verified decision bodies and the new assertions for every selected owner. The timeout and heartbeat production sites and their tests have identical contents at both revisions. Each invocation starts with a separate target directory. Each fault runs after its passing clean control with a 1,200 second limit per command.

```sh
export PROPTEST_RNG_SEED=757
out=$(mktemp -d)
python3 test-support/verification_faults.py c23cfb615 "$out/original"
python3 test-support/verification_faults.py c23cfb615 "$out/decoder" --domain-decoder --case header
python3 test-support/verification_faults.py bdaf8d0ca "$out/frozen" --baseline-tests --domain-decoder
python3 test-support/verification_faults.py bdaf8d0ca "$out/combined"
```

The first command exits nonzero on the unexpected `header` diagnostic. The runner continues scoring the other cases and retains each log. `--baseline-tests` installs the original test modules for Goal, response budgets and UTF-8 plus the original checkpoint test file. `--domain-decoder` changes only the descriptor reader in the test. Inspect the original result separately.

| Source and owner | Fault | Original | Combined |
|---|---|---|---|
| #646, observation | Skip second capture | Unscored, passes after decoder repair | Pass |
| #652, configuration | Response start 30 seconds | Detected | Detected |
| #653, SSE | Drop comment | Detected | Detected |
| Targeted, UTF-8 | Drop incomplete tail | Detected | Detected |
| Targeted, response | Exclusive limit | Detected | Detected |
| Targeted, response | Forget earlier chunks | Detected | Detected |
| Targeted, Goal | Reject budget equal to consumption | Detected | Detected |
| Targeted, Goal | Ignore observed revision | Missed | Detected |
| Follow-up, observation | Report an unloaded block as loaded | Detected | Detected |

The frozen assertions on `bdaf8d0ca` reproduced all seven outcomes for the checkpoint, UTF-8, response and Goal filters with the same decoder. The other two filters and their production code did not change between revisions. Both historical faults with a demonstrated violation were detected in both runs.

On the five targeted cases A = 4, B = 0, C = 1 and D = 0. Retention is 4/4. Detection changes from 4/5 to 5/5. The one extra failure comes from `every_mutation_checks_both_parts_of_the_observed_reference`. The control accepts an unchanged pause with the correct reference. The fault also accepts a pause with an obsolete reference. The new test fails with the accepted snapshot.

The #646 injection did not reproduce body loss. With the wire decoder repaired, the sweep can follow the blocks frontier. The separate follow-up changes the reported loaded count and fails with `1` instead of `0` in both arms. Keep the follow-up out of the original sample and exclude the inconclusive injection from retention. None of these public cases measures independent detection.

## What the added checks distinguish

| Contribution | Observed comparison | Limit |
|---|---|---|
| Enumeration | Stale versus current Goal reference, including a no-op | Owner tests only |
| Proptest | A, C, B physical completion with A, B, C canonical commits and next-request content | A failed test assumption exposed the distinction. The saved seed replays the input. |
| fast-check and browser | Native read cuts, delivered changes, keyboard selection and disk state | A coalesced file feed can lose a change at the size limit. See the [assessment](assessment.md). |
| Fuzz targets | Eleven checked-in inputs across five local decoders | Corpus replay supplies no estimate of discoveries per search minute. |
| TLC and traces | Eight valid histories and eight rejected alterations, including a displaced confirmation and a wrong recorded round | Finite observed paths only |
| Loom | The latch admits both winners on different schedules and rejects overwrites | The scheduler covers instrumented locks and atomics. OS cleanup remains a native check. |
| Verus | Production arithmetic and retry choice under explicit preconditions | I/O, clocks, persistence and callers remain outside the proofs. |

## Limits on comparison

The public controls cover one part of V0. Running earlier owner tests against refactored production can expose a regression without changing those assertions. It supplies no denominator for discovering a new operation. The eight evolution tasks, paired historical development sessions and matched leave-one-tool-out runs still need the [proposed allocation](baseline.md#independent-sample-and-proposed-study-budget). The table above records individual observations. It cannot attribute a change in CI cost or unique defect yield to any tool.

There are no scored independent submissions. False confidence, task-level churn, scenario savings, verification tokens, V0–V3 completion fractions, P95 and paired confidence intervals are unavailable. Repeated generator draws are not independent development tasks. Leave these targets open until both arms have comparable inputs and acceptance results.
