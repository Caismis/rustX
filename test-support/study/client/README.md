# Public client replay for #757 and #760

The [frozen plan](plan.md) names the original comparison at `df613417c`. This replay uses the reviewed tests at `da5a43e83`, rebased on `32626e8ef`. Both arms run on `c23cfb615` production. [Environment](environment.json) records full revisions, tool versions, source hashes, and settings. [Summary](summary.json) lists the paired outcomes and failing test IDs.

## Synthetic control

The [decoder patch](synthetic.patch) disables streaming across chunks. The [external witness](partition.json) passes on unsplit input in both states. Splitting a Greek letter fails only on faulty production. The [saved counterexample](reproducer.json) also failed only there. Seed `757` and path `0:12:6:4:35` reduced the first failing draw to `[["file-界","file-界","file-界"],false,[648164611]]`. The [64 ordinary draws](3d397186574bd599e2a48c4b5863e93820f6c82fbd475a78966cb9d53293aad7.jsonl) and [97 attempts including shrinking](9468ac9f032eb797478fadeba48324c8c8c11cab6c925bc5f2ab9bacbd85958b.jsonl) record each callback. The latter include four successful reductions. This mutation stays outside historical counts.

## Reproduce the comparison

Use a full Git checkout on Linux with Python 3.10 or later, GNU time at `/usr/bin/time`, GNU coreutils, tar, the Rust build prerequisites, and a C++ compiler with make. Use Node 24.21.0 with bundled npm, headers, and node-gyp under the Node installation prefix. Install pnpm 12.14.0 and Rust 1.100.0. Allow dependency downloads. Use a disposable checkout because the runner writes evidence beside the scripts.

From the repository root, verify the saved public results without building dependencies.

```sh
cd test-support/study/client
python3 -B audit.py
```

From that directory, run the full comparison in a fresh directory.

```sh
python3 -B run.py "$(mktemp -d)"
```

To replay just the synthetic fault with and without fast-check, run the following in the same source directory. The two controls must pass. Only the faulty combined run should fail.

```sh
python3 -B - "$(mktemp -d)" <<'PY'
import run
run.web_build(run.ALL)
for fault in (False, True):
    for arm in ('combined', 'omit'):
        row = run.web_run(run.ALL, fault, 'synthetic', 'retention', arm)
        print(arm, fault, row['exit'], row['tests'], row['log'])
        assert row['exit'] == int(fault and arm == 'combined')
PY
```

For #658, use `658` in place of `synthetic` and expect `int(fault)` in both arms. To replay #718 on the common production revision, run both states with the external witness and the selected retention checks.

```sh
python3 -B - "$(mktemp -d)" <<'PY'
import run
for fault in (False, True):
    run.rust_build(run.BASE, fault)
    name = run.BASE + ('-fault' if fault else '-clean')
    for selectors in (['witness_718'], run.COMMON + run.FIX):
        row = run.rust_run(name, selectors)
        print(row['log'])
        assert row['exit'] == (101 if fault else 0)
PY
```

## What the arms share

Each Web run copies baseline production and its fixtures into a private directory. The reviewed request test differs only in its type import. The runner verifies that changing `v106` to baseline `v104` restores the exact file. For the combined and omission arms it takes the feed test, `property-runs.ts`, Web package manifest, and lockfile from `da5a43e83`. Both use the same installed dependencies. The omission removes only the generated property. The two fixed feed checks remain. Discovery for #658 also withholds the initialization retry regression from every arm.

The Rust runner checks the six selected function bodies against `da5a43e83`. The rebase changed unrelated MCP fixtures in `execution.rs`. Both suites use the same binary per production state. Discovery substitutes the original timeout and connection retirement test for the four recovery tests. The [build adapter](../runtime/focus.py) skips unrelated test functions in disposable archives and keeps the entire selected Rust file. The recorded historical binaries predate this optimization. Fresh builds apply it to all four archives.

[Web setup](web-setup.json) and [Rust setup](rust-setup.json) record the historical and ported witnesses separately. The #718 parent uses the fix's scripted peer helpers. The archived parent and fix sources matched Git under `src`, `crates`, `Cargo.toml`, and `Cargo.lock` after accounting for the witness and helper edits. The saved parent observations and both historical binaries were reused. The fix binary passed two fresh witness runs. Its original build duration and peak memory are unknown. The recorded binary hashes identify those artifacts. A rebuild can produce different bytes.

[Web runs](web.json) and [Rust runs](rust.json) preserve execution order, logs, commands, and inventories. Join each run's `inventory` to `inventories`. Every listed ID passed except those in `exceptions`. The two independent schedules use seed 757, two repetitions, one test worker, and a 1,200-second command limit. The Linux host ran other builds concurrently. The recorded runs used warm dependency stores. Cargo used cached dependencies with network access disabled. Fresh replay allows downloads with locked versions. Command time excludes archive preparation, package installation, and binary copies. Summary runner minutes sum the four focused commands per arm. Peak memory is the largest command RSS in KiB. Two repetitions do not support a speed comparison or a tail estimate.
