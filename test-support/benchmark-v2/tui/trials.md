# Terminal owner replay

Both TUI suites detected both defects with their regressions. Neither suite detected either defect after withholding the regressions. This is a two-family result for Track 2, stratum D. It gives no estimate for the rest of the registration.

| Case | Baseline retention | Combined retention | Baseline discovery | Combined discovery |
| --- | --- | --- | --- | --- |
| #503 draft | 2/2 | 2/2 | 0/2 | 0/2 |
| #519 uncertain | 2/2 | 2/2 | 0/2 | 0/2 |

All 16 clean controls passed. In retention each faulty draft run lost `confirmed-draft-token` from the captured submission. Each also reported 22 related draft assertion failures and one timeout in the structured reselection test. The [audit](../audit_tui.py) checks their test names and diagnostic signatures. Only the captured submission counts as a detection. The status failure showed `previous kept` after an uncertain write. The Node reporter also marked its parent suite failed. Count the underlying assertion once.

The [raw archive](trials.json.gz) contains ordered per-test records including suite events, repeated names, diagnostics and skips. The reporter recorded 1,573 baseline and 1,575 combined events per retention run. One macOS-only test was skipped throughout. Discovery removed the same 35 draft or one status case on both arms. See the [removals](evidence.json). The only two extra checks exercise fast-check on delivery selection and number encoding. Baseline is therefore also the exact fast-check omission for this owner. There were no unique or reverse detections. No other tool in the study adds a check here.

## Replay

Run in a full checkout on Linux with Rust 1.100.0, Node 24.21.0, Corepack, uv and GNU time and timeout. Use a fresh scratch directory.

```sh
p=test-support/benchmark-v2
python3 -B "$p/audit_tui.py" "$p/tui/trials.json.gz"
out=$(mktemp -d)
CARGO_BUILD_JOBS=4 python3 -B "$p/tui_trials.py" "$out/replay"
python3 -B "$p/audit_tui.py" "$out/replay/trials.json.gz"
```

Both arms run `pnpm test` on `a39376a04`. Baseline takes the two changed TUI test files from `6f193671d`. The audit reconstructs the TypeScript input hashes from Git and the fault and discovery patches. Each run uses seed 757, scale 2, a 25-minute command limit and a 30-second per-test bound to let Node report blocked tests. Initial setup took 532.352 seconds. The first reported failure can lag the fault because Node buffers output. The local host ran other builds and browser jobs concurrently. The archive reports elapsed seconds and GNU time maximum RSS, with no hosted cost inference.

Earlier setup and reporter trials are excluded. The first lacked the full fixture tree. The second reached the command limit on a faulty draft and had unrelated native and temporary-directory failures on its control. The third built fresh binaries but stalled in the startup tests and was stopped. The recorded run uses the complete tree, a frozen provider installation, local native binaries and the per-test bound on both arms.
