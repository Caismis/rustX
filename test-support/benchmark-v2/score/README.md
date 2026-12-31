# Full-owner scoring on the public fork

This directory builds and scores the full-owner runs required by the [replay rules](../README.md#replay-rules). The runs use GitHub Actions on `MiNisterPaX/rustX`, as approved in [the #760 decision](https://github.com/Caismis/rustX/pull/760#issuecomment-8213184199).

A cell is `(case, owners, arm, mode, side, rep)`. [`cells.py`](cells.py) builds its tree from production `4866c45d9`:

1. Apply the fixture fixes from `77468a246` and `7fcef02f2` to every cell. These are the post-port `FIXTURES` in [the comparison generator](../../ci_experiment.py).
2. For `base`, restore the earlier checks from `6f193671d` with `ci_experiment.baseline`. This happens before the fault because some restored files also contain production code.
3. For `fault`, apply the case's fault patch.
4. For `discovery`, apply the withholding patch. On the base arm, files the arm lacks are skipped and listed under `absent`. On the combined arm, a missing file makes the cell unavailable. A withholding also removes every registry entry that exists only to require a withheld test, such as a trace case in `trace_cases.py` or a lifecycle witness in `verify_lifecycles.py`, so the build and the coverage jobs see only the remaining suite.
5. Update the `local_sha256` of every [source inventory](../../../web-console/source-inventory.json) entry whose file the fault or discovery patch changed, as the developer who made the change would have. `pnpm build` checks these hashes. The manifest lists the new hashes under `source_inventory`.
6. Add `score.yml` and keep the other workflows, because the lane check reads `ci.yml` and docs link to the workflow files. The builder fails if any of them can trigger on a push outside `main`. `score.yml` contains the `needs` closure of the owner's coverage jobs from that tree's `ci.yml`, with the FULL selection, the normal job limits and seed 757. The `push` trigger is limited to `score/**`. The plan, notification and unrelated jobs are removed, and Cargo caches are saved on the branch.

The builder fails if the shared Gate 0 fixtures differ from the baseline, or if a fault is missing from the finished tree. The workflow is part of the tree, so equal tree hashes imply equal owners and equal checks. The manifest records the first cell with a given tree and repetition as the run owner. Later cells with that tree record `reused` and the run they share. Repetition 1 commits the tree onto the port. Repetition 2 adds an empty child commit, which leaves the tree unchanged and gives the repetition its own run. Commit metadata is fixed, so the same tree always produces the same commit. Arm order comes from `random.Random(757)` drawn over every registered case, mode, repetition and side. Choosing a subset therefore preserves the remaining order.

Per-test evidence comes from the uploaded lane inventories and shard reports for `root`, member logs for `types`, `execution` and `durable`, and Vitest JSON plus browser shard reports for `web`. Member logs carry no binary names, so the workflow also uploads the member receipts and pack manifest. Each test ID then names its suite and binary, and every receipt binary must report a result. The `dev` and `tui` owners have no per-test upload yet, so the builder rejects them. Only `root` has been run end to end.

[`aggregate.py`](aggregate.py) finds each run from its branch and commit. Once the run has completed, it downloads only the evidence artifacts and caches them after every download succeeded. It records discovered, ignored, executed and failed IDs, wall time and the sum of job durations as runner minutes. Cargo hashes are removed from harness paths. A run is `pass`, `fail`, `timeout`, `infrastructure` (missing evidence for an owner, such as an inventory, the member receipts, the Vitest report or the browser inventory, or a failed download), `incomplete` (a missing shard or member binary, an unexecuted test or a duplicate execution, except as below) or `ambiguous` (a rerun attempt, or another run of the same commit). `member_tests.py` stops at the first failing binary, and the later suite steps do not run. A run whose member evidence is complete up to a binary that reports a FAILED test, with nothing run after it, is `fail` with those IDs and the flag `stopped_after_failure`, which lists the binaries that did not run. It is never a pass, so it voids a clean control. Root and browser shards run every test after a failure. A failing coverage or witness job is noted separately when the tests are complete. A cell needs passes, or failures with the same IDs, on both repetitions. Conflicting repetitions are flagged. The summary lists each arm's fault-only failures, the fault-side failures that no clean run shares, with a note for a fault that spans more than the qualified defect, such as `watch`.

## Replay

Run from a full checkout with the `fork` remote. Keep at most two fork runs in flight.

```sh
s=test-support/benchmark-v2/score
python3 -B "$s/test_score.py"
python3 -B "$s/cells.py" plan --cases lock --modes discovery --reps 1 --out "$s/proof.json"
python3 -B "$s/cells.py" push --cases lock --modes discovery --reps 1 --keys lock-base-discovery-clean-1,lock-combined-discovery-clean-1
python3 -B "$s/aggregate.py" "$s/proof.json" --reps 1 --work "$(mktemp -d)"
```

`push` stores each commit under `refs/score/<cell>/rep<n>` and pushes it with the SOCKS proxy to `score/<case>-<arm>-<mode>-<side>`. Push repetition 1 of a cell before its repetition 2. The [proof manifest](proof.json) covers the four `lock` discovery cells, whose first results are in [the proof](proof.md), and the [Stage 1 manifest](stage1.json) covers both repetitions of the 11 Stage 1 cases. [The Stage 1 plan](stage1.md) lists each case's patch status and run count, and [the Stage 1 results](stage1-results.md) give the outcome.

Caches are scoped to a branch, so only repetition 2 can reuse a warm Cargo cache. Timing comparisons should use the same repetition in each arm.

Patches under [drafts](drafts) have not been reviewed. Each `<case>.md` lists the removed test IDs and the unresolved leakage.
