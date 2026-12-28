# Phase 1 verification replay

The [baseline planner and gate](../../.github/scripts/verification.py) at `c23cfb6153eb39eb8e20c12f56977f9170661dad` reproduced all three recorded `Merge verification` verdicts. Both FULL runs used that commit. The FAST sample used an older PR head. These timings cannot establish a same-revision FAST versus FULL cost difference.

| CI run, attempt 1 | Event | Profile | Recorded and replayed gate | Wall time | Runner minutes | First actionable failure |
|---|---|---|---|---:|---:|---|
| [47062219635](https://github.com/Caismis/rustX/actions/runs/47062219635) | Pull request | FAST | Pass | 21m 22s | 44.13 | None |
| [51716324941](https://github.com/Caismis/rustX/actions/runs/51716324941) | Push to main | FULL | Pass | 37m 31s | 281.33 | None |
| [52183983960](https://github.com/Caismis/rustX/actions/runs/52183983960) | Schedule | FULL | Fail | 38m 48s | 271.38 | 28.191s, tool checksum |

## Reproduce the results

Run these commands at the repository root with the baseline `verification.py`, Python 3.12 and authenticated GitHub CLI access to Actions metadata and logs in `Caismis/rustX`. The recorded versions were Python 3.12.3 and gh 2.105.0.

```sh
policy=$(mktemp -d)
git show c23cfb6153eb39eb8e20c12f56977f9170661dad:.github/scripts/verification.py > "$policy/verification.py"
PYTHONPATH="$policy" python3 -B test-support/verification_replay.py
python3 -B test-support/test_verification_replay.py
python3 -B .github/scripts/test_verification.py
```

The first command reads the pinned attempts, the jobs and the gate logs through `gh api`. It compares `verification.plan` with the logged `PLAN` and passes the logged `NEEDS` results to `verification.gate`. Matrix jobs contribute their aggregate result to the gate and their individual durations to cost. A matching historical failure counts as a successful replay. The two test commands work offline. Expired logs or changes to the log format can prevent a live replay.

## Selection and evidence

The [FAST comparison](https://github.com/Caismis/rustX/compare/9d0dfce5caa8327a7761af1cc2987cf2cf9a4cc4...358c2f6d193f5285b2547b2d348f966290ecdda1) modified `web-console/src/presentation/agent/toolCss.ts` and `web-console/test/e2e/ui-continuity.spec.ts`. The [tested merge](https://github.com/Caismis/rustX/commit/0a1a613baf86b7d0fbb985c85756954b9209d114) joined base `9d0dfce5caa8327a7761af1cc2987cf2cf9a4cc4` and head `358c2f6d193f5285b2547b2d348f966290ecdda1`. The replay uses that head as current at gate time. Two independent controls substitute the baseline SHA as a newer head or remove `browser-report`. The gate rejects each as superseded or missing, respectively. These controls simulate failures. They do not query a live PR.

| Selection | Job IDs |
|---|---|
| Both profiles | `notifications`, `browser-prepare`, `web-client`, `browser-shard`, `browser-report` |
| FULL only | `quality`, `formal-verification`, `rust-contracts`, `rust-contracts-shard`, `rust-contracts-report`, `rust-contracts-post`, `rust-boundaries`, `rust-boundaries-shard`, `rust-boundaries-report`, `tui`, `app-server-protocol`, `native-step` |
| Neither sample | `documentation-contracts`, `rust-platform-core`, `rust-platform-boundaries`, `desktop-macos` |

FAST selected two browser shards for smoke, presentation and `ui-continuity.spec.ts`. FULL selected all six browser shards and three shards each for Rust contracts and boundaries. The older FAST workflow skipped `rust-fast` and predates `formal-verification`. The replay compares enabled IDs and omits the retired skipped result for that PR. All runs include planning and the gate. Installed release conformance on macOS was also skipped outside the gate. The suspended macOS lanes leave native behavior unverified.

## Failure and cost accounting

The scheduled run started at `2026-12-27T22:52:04Z`. The [formal job](https://github.com/Caismis/rustX/actions/runs/52183983960/job/161367923551) logged `tla2tools.jar: FAILED` at `22:52:32.1908806Z`, followed by a SHA-256 mismatch. This is a dependency integrity failure. The job finished at `22:52:34Z`. Later, [shard 2](https://github.com/Caismis/rustX/actions/runs/52183983960/job/161373255836) logged a panic in `inherited_task_names_block_rebinding_without_importing_control` and [shard 1](https://github.com/Caismis/rustX/actions/runs/52183983960/job/161373255879) in `concurrent_preparations_coalesce_onto_one_physical_build`. The gate reported `formal-verification`, `rust-contracts-shard` and `rust-contracts-report`. The replay times the first diagnostic identified by log inspection. It makes no claim about the cause of the Rust failures.

Wall time spans `created_at` through `updated_at`, including queue time and finalization. Runner minutes sum `completed_at - started_at` for every non-skipped job on `ubuntu-26.04`, including failures and parallel jobs, then divide by 60. These are elapsed runner minutes before billing adjustments. Each row covers one attempt. Cache state, peak memory, repeated-run variance and test-level coverage remain unmeasured. The replay checks job selection and verdicts without executing the suites.
