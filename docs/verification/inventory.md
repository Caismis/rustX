# Phase 1 test inventory

[CI run 51716324941](https://github.com/Caismis/rustX/actions/runs/51716324941) succeeded on attempt 1 at `c23cfb6153eb39eb8e20c12f56977f9170661dad`. These Linux FULL results cover three suites with retained inventories and reports. Owners in the script output are Rust harnesses, Playwright spec files or source directories.

| Suite | Discovered | Executed and passed | Ignored or skipped |
| --- | ---: | ---: | ---: |
| Rust contracts | 5,836 | 5,782 | 54 |
| Rust boundaries | 893 | 850 | 43 |
| Browser acceptance | 909 | 906 | 3 |

Rust discovery includes ignored names in the two lane inventories. The script matches each runnable harness path and test name to one `ok` result in its assigned shard. Each lane used three shards. The runnable sets had no overlap. Contracts excludes `boundary_suites::` from the library harness. Boundaries covers that selection separately. Empty harnesses have no output row.

The [browser coverage job](https://github.com/Caismis/rustX/actions/runs/51716324941/job/159883814999) merged six shards across 176 spec files. Each spec ID and project matched one result. Two tests require a roughly 200 MB STEP fixture via `RUSTX_GEOMETRY_LARGE_STEP_PATH`, one each in `geometry-sidebar.spec.ts` and `geometry-step-latency.spec.ts`. The third skip, `native-step.spec.ts`, [passed separately](https://github.com/Caismis/rustX/actions/runs/51716324941/job/159874929300) in the native STEP job. The table counts only the merged report.

Other Rust jobs, JS unit suites, Python checks, formal models and separate acceptance jobs fall outside these report totals. The planner suspended macOS core, full and desktop lanes. Installed macOS conformance was opt-in and skipped. Linux documentation contracts also skipped. This run supplies no macOS or FAST execution evidence.

## Tracked declarations

`git grep` at the pinned commit found 14,210 matching lines. These are source estimates. They cannot be added to report counts or used as a coverage denominator.

| Source pattern at start of line after whitespace | Matching lines | Owners |
| --- | ---: | --- |
| Rust `#[test]` or `#[tokio::test]` including inline options | 8,751 | src 3,967, tests 2,682, crates 2,050, examples 52 |
| `.ts`, `.tsx`, `.mjs` direct `it(` or `test(` | 5,180 | web-console 3,489 plus 384 in test/e2e, tui 1,222, dev 45, benchmarks 33, .agents 7 |
| Python `def test_` including async | 279 | test-support 109, benchmarks 83, .github 80, release 7 |

The scan can count fixture text, helpers and platform-specific code. It misses aliases, modifiers, multiline attributes and generated cases. One declaration can register multiple tests. The earlier plan estimate used another commit and counting method.

## Reproduce

Run from the repository root with the baseline Git object available and authenticated GitHub CLI access. Use a fresh directory so reports from different runs cannot mix. The inventories carry commit IDs. Individual result files rely on the run download for provenance.

```sh
repo=Caismis/rustX
run=51716324941
gh run view "$run" -R "$repo" --json headSha,attempt,conclusion
gh api "repos/$repo/actions/runs/$run/artifacts" --jq '.artifacts[] | [.name,.expired]'
reports=$(mktemp -d)
gh run download "$run" -R "$repo" -D "$reports" \
  -p 'rust-*-inventory' -p 'rust-*-shard-*' \
  -p browser-inventory -p web-console-browser-report
python3 test-support/verification_inventory.py "$reports"
python3 -m unittest discover -s test-support -p test_verification_inventory.py
```

The script expects the successful FULL report shape above and rejects missing results, retries and unexpected outcomes. After artifact expiry, reproducing the execution counts requires an archived copy of those downloads. The declaration scan needs only Git history.
