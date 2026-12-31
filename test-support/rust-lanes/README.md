# Rust test shards

`rust-contracts` compiles one root library test and the contracts and boundary
targets in one Cargo target directory. Cargo can build the dependency graph
in parallel. The large library test gets the runner to itself before the
remaining integration targets link. All three commands use the same pinned
toolchain, all features and the test profile. The final command supplies
one Cargo receipt, including the fresh targets from the first two commands.
Each lane archives its selected binaries at their compile-time paths.
Four contracts shards and three boundary shards run their assignments in
exact libtest batches.
The two coverage jobs verify the results against the original inventories.

`rust-member-build` stages workspace, supervisor and client harnesses.
It archives the ordinary all-features executables at their compiled paths
before a default-feature build can replace them. `rust-contracts-post`
checks the restored receipts with the root build's lane checker. It runs
those harnesses in their package directories, including bootstrap and
WebSocket, verifies the executed test IDs and checks the provider emulator.
`rust-docs` runs doctests and owns native rustdoc discovery independently.
It builds its own copy of the lane checker against the doctest dependencies
so rustdoc can start before the root artifacts arrive. Charge that build to
`rust-docs` when comparing runner minutes. The member consumer downloads
the checker from the root producer and does no compilation.

The member build also supplies the ExecutionTransport library test and a
separate archive of default-feature helpers. The helper build
checks that Cargo reused the two supervisors already staged for the client
and that their hashes match. The client and supervisor tests use all
features, including `test-support`. The root tests launch ordinary helpers,
so their executables must use default features. The worker's workspace
build can also have a different dependency feature graph.

The root build supplies nine histories, including both approval orders. The six shards and the
trace job depend on both producers. They restore the same helper archive,
validate its identity and hashes, and place the executables beside the tests.
The trace job checks the exact test IDs and replays each history and its
negative control without a Cargo build.

## Independent discovery

`check_test_lanes` reads the shared receipt for both groups and checks the
union of the two root library filters against the unfiltered library.
`rust-contracts` builds the checker and uploads it with the receipt.
`rust-contracts-post` restores both lane archives at their compile-time paths
after its member tests and runs the check there, in parallel with the shards.
The download comes from the same run, and the checker rejects a receipt
built from another commit.

Cargo metadata defines the workspace target universe. For each harness the
checker requires one matching package ID, manifest, source, kind, name,
all-features set and test profile. The executable must match Cargo's output
path and the SHA-256 recorded at build time. A missing or ambiguous match
fails the job. The checker invokes libtest directly for unfiltered, filtered
and ignored listings. It never uses a shard inventory as its coverage oracle.
Standalone checks without receipts use Cargo to acquire harnesses.

## Measurements

Use the preparation, pack and archive logs for build time, unique bytes and
compressed bytes. Actions records upload, download, extraction and execution
as separate steps. Compare first-attempt runs with similar cache restores
and report queue time separately. Historical run
[49508834178](https://github.com/Caismis/rustX/actions/runs/49508834178)
predates receipt reuse. Its blocking checks took 1,105 seconds for contracts
and 806 seconds for boundaries.

Keep tar hard links and the original test profile. In a local Linux build
at `65d6b4781`, the 1,659,558,896-byte library test executable contained
152,185,133 bytes of `.debug_line` and 219,843,645 bytes of `.debug_str`
(`size -A`). Stripping would change executable hashes and remove diagnostic
information. GNU tar preserves hard links between executable siblings.

## Artifact binding (manifest.json)

An artifact is usable only when its identity matches the checkout and runner.
The manifest records the output of `git rev-parse HEAD` (which must match
`GITHUB_SHA` in Actions), OS, architecture, host triple, Rust and Cargo versions,
Cargo.lock digest, build flags, features and profile.

The inventory binds the manifest, lane spec, harnesses and executable siblings
by identity and checksum. Each shard verifies its inputs before running them.
A missing sibling, changed selection or mismatched binary fails the job.

Loom builds only `rustx-loom` with `--cfg rustx_loom` in `target/loom`.
The harness compiles the production signal, output transition and resume guard
source files directly. It substitutes Loom mutexes and atomics, a small value
and validation closure, and an empty registry payload. The native suites check
the schema validator and real registry activity during resume preflight.

FULL runs Loom. The manual [Verus workflow](../../.github/workflows/verus.yml)
uses its own compiler and `target/verus`. Both cache keys cover runner OS and
architecture, compiler version, workflow, verification command, Cargo settings,
manifests and lockfile. Both exclude workspace crate outputs. A cache hit
still requires a fresh check and verification of the Verus download digest.

## Lane spec (`test-support/rust-lanes/*.json`)

The spec is the single declaration of what a lane executes. It is consumed by
two readers:

- `rust_test_shards.py inventory` expands each entry's `harness` selector
  (`lib:<name>`, `test:<name>`, `bin:*`, `example:*`, `bench:*`) against the
  packed binaries and runs `harness --list <libtest_args>` to enumerate the
  selected tests, subtracts ignored names, then assigns tests to shards by duration weight (LPT).
- `check_test_lanes` expands the same spec into coverage steps, so the lane
  checker's target/filter validation sees shard jobs exactly like ordinary
  `cargo test` steps.

Entry fields: `name` (free-form), `harness` (selector), `features` (the
step's feature flags, for coverage reporting), `libtest_args` (parsed with
the same rules as the `--` tail of a `cargo test` command: positive filters
and `--skip` only).

## fail-closed coverage

`rust_test_shards.py verify` reads the inventory plus every shard's
`report.json` and fails unless:

- every shard index reported (a cancelled shard is a missing report),
- every inventoried runnable test executed exactly once and ended `ok`,
- no shard ran a test outside the inventory.

The lane checker still validates at parse time that the spec's targets and
filters cover the lane's assignment, so a spec that drops a target or leaves
a stale `--skip` fails before CI ever schedules a shard.

## Why libtest shards, not nextest archives

The Codex reference workflow distributes a `cargo nextest archive` to shard
runners. We evaluated it and chose native libtest execution for this lane:

- nextest runs each test in its own process and defaults to
  `fail-fast = false` semantics per test; several suites here assume the
  libtest single-process, shared-state execution model they were written
  under (fixture servers bound per-process, `#[serial]`-style ordering
  assumptions, once-only setup in module scope). Moving them under nextest
  changes runtime semantics — exactly what this phase forbids.
- The artifact-binding and exactly-once verification machinery is identical
  either way; nextest buys per-test process isolation we neither need nor
  can afford semantically, plus a `cargo-nextest` install on every runner.
- nextest remains the right answer if a lane later wants isolation;
  `inventory`/`manifest`/`verify` are harness-agnostic and could pack a nextest
  archive instead by swapping the `run` implementation.

## Duration weights

`run` records each test's share of the shard's wall time in the report's
`durations` map. Stable libtest has no per-test timing (`--report-time` is
nightly-only), so a batch's time is spread evenly over its tests. A batch runs
its tests in parallel, so one holding a test that libtest reported running for
over 60 seconds lasts about as long as that test. Its other tests count at the
shard's mean share in batches without slow tests, and the slow tests split
the rest. `weights` averages each test over the runs given, each a directory
of one run's shard report directories:

```
python3 test-support/rust_test_shards.py weights \
  --runs <run dir>... --out test-support/rust-shard-weights.json
```

The current weights average the contracts and boundary shards of five
successful Full runs of #760 (52528720311, 52671588115, 52706059018,
52740665170 and 52859308066). Those reports predate the slow-test split, so
their batches came from the evenly spread durations and the slow tests from
each job log's libtest output. Measured per run, the slowest contracts shard
took 558 to 648 s against a 5-run mean of 1,402 s for all three. The refreshed
weights predict 350 s for each of four shards. Each shard job also spends
about 52 s outside its tests. Four shards therefore cost about 52 s more
runner time than three, and finish about 117 s earlier.

`inventory --weights` reads it; unknown tests fall back to 1.0 s. Weights are
an optimization input only — coverage never depends on them.
