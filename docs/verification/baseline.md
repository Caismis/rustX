# Baseline report for [#757](https://github.com/Caismis/rustX/issues/757)

The comparison starts at `c23cfb6153eb39eb8e20c12f56977f9170661dad`. The [approved design](https://github.com/Caismis/rustX/blob/8c7131cd76149c17b24aa9fed5138216d25ee37b/docs/verification/rustx-verification-implementation.md) adds four documents to that tree. Keep its production code, tests and merge policy available as the control.

## Public evidence

The [case manifest](../../test-support/study/cases.tsv) records dispositions and exclusions for all 20 nominated PRs. The [screening log](../../test-support/study/history.tsv) retains direct commits. Use the [replay commands](../../test-support/study/README.md) to verify [per-family detections](../../test-support/study/results/history.json), [omissions](../../test-support/study/results/omissions.json) and [source hashes](../../test-support/study/results/scope.json). The [comparison](comparison.md) separates escaped defects, earlier controls and targeted mutations. The [assessment](assessment.md) covers the consolidated suite.

## Observed protection

The [inventory](inventory.md) reconciles 5,782 contracts, 850 boundary tests and 906 browser passes with their individual reports. It separates ignored and skipped tests and lists the suites without those reports. The [replay](replay.md) reproduces two passing verdicts and a failed scheduled run. A missing result or superseded PR head blocks the merge. The successful Linux FULL run took 37m 31s and 281.33 runner minutes. The earlier FAST run took 21m 22s and 44.13 runner minutes. These samples differ in revision and scope. Neither supplies a median, a repeatability estimate or macOS evidence.

Preserve every high-severity detection, each distinct effect and diagnostic of any retired assertion, and every critical counterexample. No test is nominated for retirement. Keep the process, SQLite, network, client and browser witnesses even where a model exercises a related decision.

## Public calibration set

The [replay tool](../../test-support/verification_faults.py) runs the selected owner tests without a fault first. It then changes one production site, looks for the expected test failure and restores the file. A passing fault run counts as a miss. A missing test, unexpected diagnostic, timeout or build failure leaves the case unscored. Each invocation exports a fresh checkout and uses a private build directory. Use a new output directory for each run.

| Source | Case | Required observation | Severity |
|---|---|---|---|
| [#646](https://github.com/Caismis/rustX/pull/646) | header | Skip the second capture near 16 KiB and check whether the body remains renderable | High |
| [#652](https://github.com/Caismis/rustX/pull/652) | timeout | Default response start falls to 30 seconds | Normal |
| [#653](https://github.com/Caismis/rustX/pull/653) | heartbeat | The parser loses a complete comment between data lines | Normal |
| Targeted | eof | An incomplete scalar disappears at end of stream | Normal |
| Targeted | equality | A response exactly at the byte limit fails | Normal |
| Targeted | cumulative | Many small chunks evade the total budget | High |
| Targeted | budget | Editing a Goal budget to exactly the consumed count fails | Normal |
| Targeted | stale | A stale revision authorizes mutation | High |
| Follow-up to #646 | frontier | A dropped display claims that one block is already loaded | High |

The first three cases isolate conditions from the linked fixes. Severity here is a calibration classification. The sample estimates detection in the named owner tests only. The frontier case was added after the first header run and is reported separately.

```sh
python3 test-support/verification_faults.py c23cfb615 /tmp/public-original
python3 test-support/verification_faults.py c23cfb615 /tmp/header-decoded --case header --domain-decoder
python3 test-support/verification_faults.py HEAD /tmp/public-current
```

With the header change, the original test tries to deserialize a wire integer directly as `u64`. The second command isolates that diagnostic by using the same domain decoder as the inbox and canonical tests. Both the clean and changed builds then pass. Dropping the second capture alone leaves a working blocks frontier in this sweep. The separate frontier mutation exercises loss of that protection.

## Independent sample and proposed study budget

The [Benchmark v2 registration](../../test-support/benchmark-v2/README.md) extends the original study. It records 24 main-line candidates, 20 pre-merge fixes, two sealed batches and the evolution tasks. These are inputs awaiting qualification. Both archives remain closed.

Eight cases prepared independently against the baseline were sealed before the new checks. The private archive has SHA-256 `da65091a482d7bec093b3768470d3dd5a49de07108dd5b25f8ee372f541f2f50`. Keep acceptance inputs out of implementation sessions. The following allocation awaits agreement before unblinding.

* Run each defect on clean and faulty production in each arm. Repeat twice with seed 757 and a 20-minute limit per command. Keep timeouts and disagreements separate. Rerun critical failures from saved inputs.
* Use the eight changes below. Freeze verification at V0, allow type and observation edits at V1, independent properties at V2 and new scenarios at V3. Count exercised objects, behaviors and fault sites once. Record the first stage that executes and passes all applicable checks. A compiler diagnostic earns no execution credit.
* For paired development, use fresh GPT-6.3 Astra Low sessions, 15 minutes per submission, two repetitions per arm and randomize order with seed 757. Withhold the historical solution and score incomplete and CI-failing submissions too. Separate mixed work from verification tokens and time. Record repairs, touched files and added plus deleted lines separately for production and verification.
* Compare matched Linux FAST and FULL runs with cold and warm caches separately. Use two repetitions per cell and the existing workflow timeouts. Record first actionable failure, peak memory, elapsed runner minutes, wall time, conflicting outcomes and faults per runner minute. Measure the five scheduled searches separately at 900 seconds per target. Omit one contribution per ablation and retain shared detections.

| Change | Objects and required observations | Fault to distinguish |
|---|---|---|
| Goal operation | Current and stale references, active and exhausted budgets | Stale write or extra charge |
| Permission mode | Default, allow, deny and ask with and without elevation | Executor starts after denial |
| Async event | Event before and after cancellation, subsequent terminal event | Duplicate publication |
| Synchronization operation | Reservation, observation and release | Inactivity while reserved |
| SQLite write | Before and after commit, reopen, stable replay | Lost or duplicated durable effect |
| Protocol variant | Direct and framed requests, detach and reconnect | Stale attachment or mismatched response ID |
| UI control | Success, rejection and reread, keyboard and pointer | Stale value or unreachable action |
| Equivalent proved refactor | Zero, equality, overflow and ordinary values | Inclusive bound becomes exclusive |

## Decision rules

Use shared A, lost B, gained C and missed by both D. Report retention A/(A+B), detection (A+C)/(A+B+C+D) and each B by severity. False confidence is hidden failures among CI-passing submissions divided by all CI passes. Missing acceptance for any pass leaves the rate unresolved. Leave empty denominators unavailable. Keep repeated runs together when resampling whole tasks or defect families for paired 95% intervals. Claim a direction only when the interval excludes zero.

The [plan targets](https://github.com/Caismis/rustX/blob/8c7131cd76149c17b24aa9fed5138216d25ee37b/docs/verification/rustx-verification-plan.md#assessing-the-upgrade) are higher independent detection, lower false confidence, at least 60% fewer new hand-written scenarios, at least 30% less verification churn and at least 20% fewer verification tokens. Most tasks should finish by V2. Median wall time, median runner minutes and flaky rate should not rise. Report P95 separately. None of those targets waives a preservation failure.
