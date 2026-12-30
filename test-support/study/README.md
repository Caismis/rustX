# Reproduce the public comparison for #757

Use the full history of [PR #760](https://github.com/Caismis/rustX/pull/760). The commands run from the repository root on Linux. Use a disposable checkout and a new scratch directory for each experiment. The live comparison writes fresh results beside the scripts. Keep the published receipts in a different checkout. The study runs outside CI.

## Verify the published evidence

Use Python 3.12, Git, GNU tar and `sha256sum`. No browser, network or compiler is needed for this audit. Leave Python assertions enabled.

```sh
(cd test-support/study && sha256sum -c SHA256SUMS)
python3 -B test-support/study/verify.py
```

The audit verifies [file digests](results/SHA256SUMS), reconstructs the three lane summaries from their saved checks and diagnostics, checks historical parents and the frozen plans, and recomputes the [family scores](results/history.json) and [cost arms](results/costs.json). It compares the reviewed tree with the historical delivery at `0802e2324`, including the three retested Web files. It checks that only reports and evaluation scripts changed between those commits. This audit covers the published comparison. It neither runs the recorded binaries nor certifies later product changes. Use the [separate FULL study](../../docs/verification/full/README.md) for subsequent CI revisions.

The [screening log](cases.tsv), [first-parent join](history.tsv), [selection rules](cohort.md) and [command selection](commands.md) were published before scoring. The original plans refer to the pre-rebase branch. See [scope.json](results/scope.json) for the revisions used here. The [client](client/README.md), [runtime](runtime/README.md) and [durable](durable/README.md) notes describe the build adapters, exclusions, replay of individual failures and exact check inventories.

## Replay one case and one omission

Use Node 24.21.0 with bundled npm, node-gyp and headers under the same installation prefix, pnpm 12.14.0, GNU time at `/usr/bin/time`, GNU timeout, make and a C++ compiler. Allow downloads for missing locked dependencies.

```sh
python3 -B test-support/study/example.py "$(mktemp -d)"
```

The witness on `8e07ae251` fails for two pending releases. The control with one release and the fix at `8092a9e80` pass. On the common tree, both selections detect the capacity error. Only the complete selection detects the separate split-character mutation. The script verifies every retained test ID. The minimized input and failure are in [reproducer.json](client/reproducer.json).

## Run the full comparison

Use x86-64 Linux with the system build dependencies in [CI](../../.github/workflows/ci.yml), Python 3.12, Rust 1.98.1 for both historical #366 builds, Rust 1.100.0, Rust 1.100.1 for Verus and the Node setup above. Put Verus `0.2026.12.20.7c69201`, Java and cargo-fuzz 0.13.2 on `PATH`. Use the exact TLC and Lean 4.19.0 downloads and hashes in CI. Export absolute `TLC_JAR` and `LEAN_BIN` paths. The search used `rustc 1.103.0-nightly (69d1f356e 2026-12-27)` via the `nightly` toolchain. Check `rustc +nightly --version` before searching. Reserve space for independent Cargo targets and browser binaries. Use the same shell for the following blocks.

```sh
set -eu
export PYTHONDONTWRITEBYTECODE=1 CARGO_BUILD_JOBS=3 CARGO_PROFILE_TEST_DEBUG=0
export PROPTEST_RNG_SEED=757 RUSTX_FC_SEED=757
s=test-support/study
out=$(mktemp -d)
export RUNTIME_STUDY="$out/runtime" DURABLE_WORK="$out/durable"
mkdir "$DURABLE_WORK"
```

Run the three historical lanes. Keep both repetitions and all failures. The diagnostic probes after #682 are optional for fresh scoring. Their commands are in the [runtime notes](runtime/README.md#why-682-conflicted). The archive in the published runtime directory belongs to the original observations, so use a scratch copy for the fresh runtime summary.

```sh
python3 "$s/client/run.py" "$out/client"
r="$out/runtime-scripts"
mkdir "$r"
cp "$s/runtime/"*.py "$s/runtime/"*.patch "$s/runtime/"*.rs "$s/runtime/"*.inc "$s/runtime/plan.md" "$r/"
python3 "$r/run.py" history
python3 "$r/ports.py"
python3 "$r/score.py"
python3 "$r/summarize.py"
cp "$r/158.json" "$r/682.json" "$r/690.json" "$r/summary.json" "$s/runtime/"
d="$s/durable"
python3 "$d/companions.py"
python3 "$d/run.py" historical
python3 "$d/ports.py"
python3 "$d/score.py"
python3 "$d/pack.py"
python3 "$d/results.py"
python3 "$s/aggregate.py" --record
```

Run the published controls and mutations separately. The two root filters retain their entire owner files. The focused adapter suppresses unrelated libtest code generation in the disposable archive. `--baseline-tests` restores the earlier owner checks on the same production code. `--domain-decoder` corrects the baseline test's interpretation of a wire integer. The historical SQLite replay keeps the prepared-transcript helpers with their production revision.

```sh
python3 "$s/checkpoint.py" "$out/checkpoint"
python3 "$s/controls.py" "$out/controls"
python3 "$s/images.py" "$out/controls"
python3 "$s/search.py" "$out/search"
python3 "$s/calibration.py" --reference "$out/reference"
python3 test-support/verification_faults.py c23cfb615 "$out/baseline" --case timeout --case heartbeat
for arm in combined frozen; do
  set --
  if [ "$arm" = frozen ]; then set -- --baseline-tests --domain-decoder; fi
  python3 test-support/verification_faults.py da5a43e83 "$out/$arm/run" "$@" \
    --case header --case frontier --case eof --case equality --case cumulative --case budget --case stale
done
python3 "$s/calibration.py" --collect "$out"
```

For the matched commands, use independent checkouts. Install all three locked dependency trees before measuring. The Web build needs native workspace bindings. The browser run also needs the host binaries, the numeric fixture and Chromium. `mixed.py` checks the original file before loading the reviewed browser test, logs realized widths and restores both instrumented files on exit.

```sh
base="$out/base"
combined="$out/combined-tree"
git worktree add --detach "$base" c23cfb615
git worktree add --detach "$combined" da5a43e83
for tree in "$base" "$combined"; do
  for project in protocol/app-server tui web-console; do
    (cd "$tree/$project" && pnpm install --frozen-lockfile --ignore-scripts)
  done
  (cd "$tree/web-console" && pnpm build:host)
done
(cd "$combined" && cargo build --workspace --bins --locked && cargo build -p rustx-types --example number_wire --locked)
(cd "$combined/web-console" && pnpm exec playwright install chromium && pnpm build)
python3 "$s/mixed.py" "$combined" "$out/mixed"
python3 "$s/duplicate.py" "$combined" "$out/duplicate"
failed=0
for lane in web rust models loom trace capture proof; do
  python3 "$s/blocks.py" "$lane" "$base" "$combined" "$out/blocks" || failed=1
done
test "$failed" = 0
python3 "$s/costs.py" --collect "$out/blocks"
for item in checkpoint controls mixed duplicate; do cp "$out/$item/$item.json" "$s/results/"; done
cp "$out/controls/images.json" "$s/results/"
cp "$out/search/fuzz.json" "$s/results/"
python3 "$s/audit_controls.py"
python3 "$s/omissions.py" --record
python3 "$s/scope.py"
```

The `capture` lane runs the same native trace programs with their comparator replaced by a receipt for each event stream. It repeats the member witnesses in that target directory. The audit compares both inventories with the `trace` lane. The protocol omission excludes only the two model pairs and the comparison of the captured streams.

To rerun the FULL costs at the later PR head `4dbc01445`, check it out in the combined tree and pass it as the revision. That FULL selection has no Verus job, so skip the `proof` lane. The rerun also skips `capture`, so it has no protocol omission. The audit writes [costs-4dbc01445.json](results/costs-4dbc01445.json) and leaves `costs.json` unchanged.

```sh
current=4dbc01445a7e4c358c472461cae0cae4d15e8233
git worktree add --detach "$out/current-tree" "$current"
# Install and build the Web host in this tree as above.
for lane in web rust models loom trace; do
  python3 "$s/blocks.py" "$lane" "$base" "$out/current-tree" "$out/current" --revision "$current"
done
python3 "$s/costs.py" --collect "$out/current" --revision "$current"
```

Inspect `$out` for individual logs and GNU time files. Fresh costs, binary hashes, schedules of native events and libFuzzer throughput can vary. Preserve any timeout or unexpected signature alongside the new receipts. A clean build timeout leaves the cell unscored. The offline checksum file applies only to the published results.
