# Public Track 1 launcher, #639

Stratum B, high severity. [Registration](../public.tsv) and [protocol](../README.md). Count the two owners once. This public replay cannot establish blind discovery, historical CI behavior or a cost change.

## Partial result, unscored

Both external comparisons qualified twice. The affected launcher omitted the canonical workspace twice and the historical reference admitted it twice. The clean port admitted it twice and the faulty port omitted it twice. `dev-logs.json.xz` contains the eight witness logs and all 24 dev logs keyed by run name. `python3 -B test-support/benchmark-v2/launcher/check.py` checks the bundle offline without native binaries or Git history.

| Dev arm | Retention clean / fault | Discovery clean / fault |
| --- | --- | --- |
| Baseline | 2 pass / 2 matched | 2 pass / 2 pass |
| Combined | 2 pass / 2 matched | 1 pass, 1 timeout / 2 pass |
| Omit fast-check | 2 pass / 2 matched | 2 pass / 2 pass |

All six retention failures were the missing `initialWorkspaces` comparison in the same test. This is shared dev retention with no unique or reverse observation. Discovery lost that signal. Combined discovery is inconclusive because the second clean SIGHUP test timed out. Each retention run listed 62 dev tests and each discovery run listed 60.

Web was curtailed under host saturation. Seven of 24 Vitest cells completed, each with six ignored tests and unmatched failures including timeouts. In baseline, combined, omission order the first clean repetition had 18, 29, 31 failures and the first fault repetition had 39, 28, 24. The second clean baseline had 41. The remaining five second-repetition cells and all 12 discovery cells are missing. Concurrent load limits interpretation of both failures and timing.

Six of 144 browser cells failed before Playwright started. Shards 5 and 6 lost the first clean retention repetition in all arms to a server-log creation race, fixed in `shard.sh`. The next six runs exercised the omission arm. Clean shards 1–4 reported 5, 1, 13 and 1 failures respectively. Fault shards 5 and 6 reported 1 and 6 failures. The remaining 132 cells did not run. No shard has a matched clean and faulty pair. The family has no scorable retention, discovery, unique, reverse or omission comparison.

## What the witness observes

`witness.mjs` launches development Web with a symlink to one directory containing a space. On `19970fdb5` and `0ae4f6ffb` the injected spawn records the real launcher's App Server arguments and supplies readiness. The host registry must contain the canonical path. The fault is zero matching native roots. This checks the handoff only. Historical binaries and shell tools are not executed.

[PR #649](https://github.com/Caismis/rustX/pull/649) moved the admission handoff to `initialWorkspaces`. Reversing #639 literally would test obsolete syntax. `port.patch` withholds that field from local development Web while preserving installed and remote behavior. The port witness starts the real native server and uses the real Web host against its endpoint, replacing only the Web carrier. It checks the Client catalog in a fresh runtime. Empty catalog and absent launch input must coincide. The port represents loss of the requested initial registration. It does not establish that every modern execution tool is disabled. Neither witness enters an owner suite.

## Pairing and leakage

`setup.sh` extracts production and lockfiles from `4866c45d9`. `run.py` restores the changed checks from `6f193671d` for `base`. Both revisions have the same dev tree. `combined` retains all checks. `omit` removes just fast-check, including the entire generated browser file, and keeps both deterministic feed tests. Other tools in the issue have no checks in these owners. The runner verifies the changed Web test file set, uses `random.Random(757)` per suite in retention then discovery order and runs two repetitions of each clean and fault arm. FULL uses seed 757 and scale 2. Job limits are 1,200 seconds for qualification, 1,800 for dev and Vitest and 3,600 per browser shard.

For discovery `discovery.patch` removes the two #639 execution grammar expectations, the explicit scope test and missing execution helper case. It excludes `initialWorkspaces` from the host configuration comparison while retaining the remaining fields. The runner also withholds `dev-launcher.spec.ts` and `plaintext-lan.spec.ts`, all three later browser scenarios that launch with `--workspace` and depend on automatic registration. This conservatively removes their unrelated checks too. Process fixture helper files remain prerequisites. Server-only picker tests register directly and never call the launcher. No other equivalent assertion, seed or snapshot was identified. The old argv assertion no longer applies. Residual indirect leakage cannot be ruled out.

## Reproduce

Run from the repo root in a full Git checkout. Use Linux x86-64, Node 24.21.0, cached Corepack pnpm 11.13.1 and frozen packages, uv with its offline provider dependencies, Rust 1.100.0 and a populated default Cargo registry. Supply the six prebuilt debug binaries from clean `4866c45d9` in `NATIVE`. The local run copied `/tmp/rustx757/target/debug` binaries and records their hashes. There was no independent build attestation. The fixture script builds only the two member libraries used by the example, redirecting its root re-exports to those libraries. The pinned Playwright image must be in local containers/storage. `image.sh` verifies its manifest digest and layer metadata and mounts the layers read-only using user namespaces, overlayfs and Bubblewrap. It uses the image fonts, browser and Node with the frozen Playwright modules. This substitutes for Docker/Podman on this host.

```bash
set -euo pipefail
p=$PWD/test-support/benchmark-v2/launcher
w=$(mktemp -d)
# Use a short absolute path outside a Git worktree.
bash "$p/setup.sh" "$w/r" "$NATIVE"
python3 -B "$p/run.py" "$w/r" dev
# Optional full Web replay on a sufficiently provisioned runner
for tree in v s{1..6}; do bash "$p/setup.sh" "$w/$tree" "$NATIVE"; done
python3 -B "$p/run.py" "$w/r" browser
python3 -B "$p/run.py" "$w/v" web
mkdir "$w/f"
bash "$p/fixture.sh" "$w/f"
(
  cd "$w/r/web-console"
  export TMPDIR="$w/r" PATH="$w/r/bin:$PATH" pnpm_config_verify_deps_before_run=false
  pnpm exec vite build
  node scripts/provenance.ts --artifact
  node scripts/geometry-runtime.ts --artifact
)
for i in {1..6}; do
  cp -a "$w/r/web-console/dist" "$w/s$i/web-console/"
  mkdir -p "$w/s$i/target/debug/examples"
  ln "$w/f/target/debug/examples/document_artifact_fixture" "$w/s$i/target/debug/examples/"
  python3 -B "$p/run.py" "$w/s$i" "shard$i"
done
python3 -B "$p/run.py" "$w/r" report
python3 -B "$p/check.py"
```

`check.py` audits the published evidence. `report` generates fresh files in `$w/report`. Run each command with a new output directory. Separate shard trees can run concurrently. Allow short scratch paths for native sockets. The browser inventory uses the repository's FULL six-way assignment and the normal Playwright config. Keep scratch logs private because launcher failures can print disposable credentials.

## Reading the records

`evidence.json` names each cell by mode, repetition, side and check arm. `inventory.json.xz` holds JSON. Dev and Vitest use zero-based failed and ignored indexes into sorted test names, retaining duplicate occurrences. Executed IDs are the inventory minus ignored tests when collection completed. Browser IDs map to Playwright titles and shard files. Missing means no outcome was observed. A timeout is not a pass. Raw logs remain in scratch with SHA-256 in the evidence. Setup seconds cover shared package and binary staging per tree and per-cell input preparation separately. Runner minutes are local command wall seconds divided by 60. RSS is GNU time maximum child RSS in KiB. First failure is the first matching output line, subject to reporter buffering. Concurrent host load, warm dependency caches and shared setup preclude CI timing claims.
