# Replaying the public runtime pairs

Both suites detected #690, #158 and #682 twice in retention (A=3). Both missed #690 and #158 in discovery (D=2). **#682 discovery remains unscorable.** The first combined faulty run failed the native delivery test and the second passed. Neither produced the rollback signature. There were three attempts in each mode, no losses or gains among scorable pairs, and no discovery retention denominator.

## Verify the published run

Use a full Git checkout on Linux. Run these commands at the repository root with Python 3.12 and GNU tar. The audit needs no Cargo build, external marker or pre-rebase branch. It checks the archive digest, reconstructs the inputs and schedule, verifies the listings and logs, then compares the regenerated summary byte for byte.

```sh
set -eu
r=test-support/study/runtime
work=$(mktemp -d)
export RUNTIME_STUDY="$work/evidence" PYTHONDONTWRITEBYTECODE=1
mkdir "$RUNTIME_STUDY"
cp -R "$r" "$work/runtime"
python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["logs_sha256"], sys.argv[2])' "$r/summary.json" "$r/logs.tar.gz" | sha256sum -c -
tar -xzf "$r/logs.tar.gz" -C "$RUNTIME_STUDY"
python3 "$work/runtime/summarize.py"
cmp "$r/summary.json" "$work/runtime/summary.json"
```

For one saved case, use the same extracted evidence and run `PYTHONPATH="$work/runtime" python3 -c 'import summarize; print(summarize.verify("682")["outcome"])'`. The original conflict is in `682-discovery-1-fault-combined.log`.

## Run a new comparison

Use Rust 1.100.0 via rustup, Cargo dependencies for the historical lockfiles, GNU time and timeout. Run at the repository root. The copy keeps fresh results separate from the published observations. Use a new directory each time.

```sh
set -eu
r=test-support/study/runtime
work=$(mktemp -d)
export RUNTIME_STUDY="$work/builds" PYTHONDONTWRITEBYTECODE=1
mkdir "$work/runtime"
cp "$r"/*.py "$r"/*.patch "$r"/*.rs "$r"/*.inc "$r/plan.md" "$work/runtime/"
python3 "$work/runtime/run.py" history
python3 "$work/runtime/ports.py"
python3 "$work/runtime/score.py"
python3 "$work/runtime/summarize.py"
```

For #682 alone, append `682` to `run.py history` and `score.py`. Keep `ports.py` and read `$work/runtime/682.json` in place of the full summary. To repeat the diagnostics after scoring, run `python3 "$work/runtime/repeat.py"` and `python3 "$work/runtime/trace.py"`. Run `summarize.py` again after both diagnostics for a full comparison. Native event ordering varies.

## What the rebase changed

The [frozen plan](plan.md) at `c9dbe5b3d` survives byte for byte at `614a979c0`. The original receipts retain `df613417c`. The reviewed change at `da5a43e83` relative to `32626e8ef` adds only the latest-schema enumeration to the selected files. Upstream changed the surrounding MCP and subagent sources. `ports.py` applies just the 40 added lines to the `c23cfb615` catalog. Both arms keep the same production tree, fixtures and locked dependencies at `c23cfb615`. The baseline excludes the enumeration by exact ID.

The reconstructed files match every build receipt, including the witnesses and discovery edits. The [summary](summary.json) pins the reviewed commits, production tree, catalog and lock hashes. Each family JSON pins the patch, plan, original scripts, build inputs, executable hashes, selectors and commands. The rebase changed no scored input, so the 48 original commands stand. The published builds used four Cargo jobs. New builds use three and extract with `tar -xm` to avoid stale workspace dependencies. Test execution still uses seed 757, two paired repetitions, one libtest thread, exact IDs, and 1,200 seconds per command. Warm shared-host times include Cargo lock waits and support no speed claim.

## Why #682 conflicted

The native test saves `AGENTS.md` twice, replaces `.agents/skills`, then writes a skill. `wait_until_ready` accepts any pending event for the context. On Linux, notify 8.2.1 can emit both `Name(To)` and `Name(Both)` for one rename. A drain between those callbacks lets the same save satisfy two waits. In `trace-83.log` and `trace-86.log`, two rename cookies produced four `AGENTS.md` batches before any skills callback. The last assertion consequently inspected the second save. The original log records the same batch but lacks callback timestamps. The clean trace establishes a sufficient cause without injecting a failed registration.

`repeat.py` alternated the two saved binaries using the original ten discovery IDs, one thread and the original working directory. `trace.py` added callback and drain logging under the watcher lock to a separate clean discovery build and ran only the native test. All diagnostic runs remain outside scoring.

| Diagnostic | Pass | Only `AGENTS.md` | Readiness timeout |
| --- | ---: | ---: | ---: |
| Clean selection | 91 | 5 | 4 |
| Faulty selection | 92 | 6 | 2 |
| Clean native trace | 94 | 2 | 4 |

## Why the fourth wait timed out

The clean watcher can silently lose recursive coverage during directory replacement. In archived traces 8, 43, 61 and 82, the first two drains returned `AGENTS.md`. The third returned `.agents/skills` with both resync and coverage loss clear. No callback followed. That puts the timeout at the fourth wait, after the test created `new-skill` and wrote `SKILL.md`.

The [separate replay](watch_gap.json) caught the same timeout without syscall delays. During the wait, the file contained the expected bytes. Linux `/proc` showed watches on the workspace and `.agents` alone. The `wd` values are kernel watch descriptors. A null value means the directory had no watch in that instance.

The paired `strace` runs explain how this happens in `crates/execution-client/src/watch/config.rs`.

1. The original `skills` moves to `skills.old`. `actual_watch_path` sees `ENOENT` and selects a nonrecursive watch on `.agents`.
2. In the delayed run, `skills.new` moves into place before `apply_watch_transitions` acquires that parent watch. The watcher misses the move that would promote it back to recursive coverage. It accepts the stale fallback without checking the path again.
3. The test drains the move-out notification, creates `new-skill` and writes the file. Neither operation changes a direct child of `.agents`. The fourth wait expires. In the control, the parent watch precedes the move-in. The watcher registers the replacement and delivers `new-skill`.

This is a watcher race distinct from the duplicate-save assumption. The parent registration succeeded and the later writes followed the drain. The archived logs lack kernel state, so the replay establishes a sufficient cause for their signature. The #682 witness concerns failed partial registration and another subscriber's coverage. Discovery remains unscorable.

After `trace.py` in a fresh comparison, run the following command on Linux with readable process `fdinfo` and `strace` 6.8 with tracing permitted.

```sh
python3 "$work/runtime/watch_gap.py" "$RUNTIME_STUDY/trace" > "$work/watch_gap.json"
```

The script runs the exact native test until a timeout or 100 attempts. It samples watches after half a second and reports `timeout_observed=false` if no timeout occurs. Both controlled runs delay return from the first four renames by 20 ms. Only the delayed run pauses entry to the third `inotify_add_watch` for 80 ms. No syscall result changes. The script checks the observed order and fails if the schedules differ. Raw syscall text stays in a temporary directory. These schedules demonstrate causation and give no estimate of failure frequency.

## Evidence and limits

[The archive](logs.tar.gz) includes the original runner, build logs, libtest listings, witness outputs, GNU time files, diagnostic receipts and traces. Each record's `key` names its `.log` and `.time` files. For a scored run, use `binary --exact --test-threads=1` followed by the mode and arm inventory. `runs` preserves execution order. `failed` lists all failures. `actual` records unexpected outcomes. The raw logs retain full diagnostics. Local verification also checked executable hashes before archiving. The archive omits binaries.

The MCP parent used the full library build. `focus.py` disabled unrelated test functions in subsequent disposable library trees. The `.focus` files record counts and hashes. An initial library probe missed the execution-client binary tests. A stale dependency caused E0560 in an early watch build. The runner refreshed local crates before scoring. Discovery removes the six watch regressions and projects away `coverage_lost`, withholds the child journal assertions while retaining parent and total checks, and excludes two MCP regressions.

The five detecting checks cover failed retirement, cancellation provenance during drain and competing requests, and partial registration with and without an existing descendant. Witnesses run separately. They share some fixtures with scored checks. These focused public cases cannot establish independent discovery, historical CI coverage or a comparative improvement. No generated draws, proofs, traces from protocol alignment or search jobs enter the scored inventory.
