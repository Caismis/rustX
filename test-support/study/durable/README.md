# Durable public replay for #757

## Results on da5a43e83

All 48 cells completed. Both repetitions agreed on every scored outcome. [Per-check failures and ratios](results.json) give three shared detections (A) in retention and three shared misses (D) in discovery. Neither mode had baseline-only (B), combined-only (C) or unscorable (`?`) pairs. Retention preserved 3/3 baseline detections. Discovery detected 0/3 and its retention ratio is undefined because the baseline detected none. These three purposively selected families cannot establish a general improvement.

| Family | Retention IDs, baseline / combined | Discovery IDs, baseline / combined | Shared retention failures |
| --- | --- | --- | --- |
| #366 | 15 / 19 | 6 / 10 | Interrupt after adoption and interrupt across a second reopen both left the Goal Active. |
| #671 | 16 / 16 | 10 / 10 | The durable trace read rejected retained content after mutation advance. |
| #672 | 19 / 19 | 18 / 18 | The new Session prepared a disabled plugin from the creation cache. |

The #366 native regression failed on both faulty runs. In a separate capture the child forwards its already-read snapshot before asserting, so the parent can emit the final interrupt. Both clean traces matched six steps and TLC rejected the damaged control at step two. Both faulty traces matched five steps and failed at step six with `foreign interruption`. Omitting the comparator accepted the identical captures, with zero unique family losses because native checks already detected #366. Discovery withholds the trace source. Neither other fault enters this model.

## Reproduce

Use a full Git checkout on Linux with Python 3.12, rustup, Rust 1.98.1 for the #366 pair and 1.100.0 for the other builds, GNU time and timeout, Java 21 on PATH and the TLC jar whose SHA-256 is `660e7b331afbf57249801377f8352d12d953c838bf94e1dedd6b4c42bc6766c8`. Run from the repository root. To check the published evidence without building Rust or running TLC, use the first block. It checks the file hashes, expands deduplicated logs, verifies the schedule and selected IDs against libtest lists, checks diagnostics and regenerates the results.

```sh
set -eu
d=test-support/study/durable
export DURABLE_WORK="$(mktemp -d)"
cp -r "$d" "$DURABLE_WORK/audit"
python3 -B "$DURABLE_WORK/audit/results.py"
cmp "$d/results.json" "$DURABLE_WORK/audit/results.json"
```

To replay the archived #366 omission without compiling, run the following from the repository root after the audit block. It extracts the original six observations and checks the specific rejection. Use `TLC_JAR` and Java 21 as above.

```sh
export TLC_JAR="${TLC_JAR:-$HOME/.cache/tla/tla2tools.jar}"
events="$DURABLE_WORK/fault.events"
python3 -B - "$d/commands.jsonl.gz" > "$events" <<'PY'
import gzip, json, sys
logs = {}
for row in map(json.loads, gzip.open(sys.argv[1])):
    if 'output' in row:
        logs[row['log']] = row['output']
    if row['name'] == 's1-366-retention-da5a43e83-366-native':
        print(json.dumps([json.loads(line.split('TLC_OBS ', 1)[1])
                          for line in logs[row['log']].splitlines() if 'TLC_OBS ' in line]))
        break
PY
test_id=boundary_suites::durable::process_death::conformance::goal350_process_death_after_adoption_interrupt_pauses_without_refund
python3 -B "$d/score.py" all "$events" "$test_id" > "$DURABLE_WORK/all.log" 2>&1 || test "$?" = 1
grep 'first unmatched prefix 6.*foreign interruption' "$DURABLE_WORK/all.log"
python3 -B "$d/score.py" omit "$events" "$test_id"
```

To run the comparison in a fresh scratch directory, set `TLC_JAR` to the jar path. These commands keep the published files intact. The copied scripts write new patches, logs, manifest and results under the scratch directory. Use a filesystem with room for multiple Cargo targets and executable copies. The per-command timeout includes compilation. If a cold build times out, retain the diagnostic separately and repeat with its warmed target and a fresh source extraction.

```sh
set -eu
export TLC_JAR="${TLC_JAR:-$HOME/.cache/tla/tla2tools.jar}"
test -r "$TLC_JAR"
export DURABLE_WORK="$(mktemp -d)"
cp -r test-support/study/durable "$DURABLE_WORK/replay"
d="$DURABLE_WORK/replay"
python3 -B "$d/companions.py"
python3 -B "$d/run.py" historical
python3 -B "$d/ports.py"
python3 -B "$d/score.py"
python3 -B "$d/pack.py"
python3 -B "$d/results.py"
```

To replay one historical case, run the companion step and `python3 -B "$d/run.py" historical 'h366-a775e7094^' h366-a775e7094`. Fresh scoring also saves each capture under `$DURABLE_WORK` with the corresponding schedule prefix and `.events` suffix.

## Rebase and coverage

[The original plan](plan.md) describes the pre-rebase comparison. The baseline is `c23cfb615` and the combined suite is `da5a43e83`. Both use the latter's production tree, lockfile and three saved single-file reversions. The baseline is a port of the focused selectors to current APIs. Main `32626e8ef` (#754) removed the Goal configuration toggle, changed plugin settings and removed the three `automatic_commit` membership tests. Both arms use that upstream fixture adaptation. The baseline uses the two process-death files from `32626e8ef` before #760 added trace capture. The combined arm adds the SQLite lifecycle tests and two Goal mutation and budget examples. Neither arm can exercise the old disable/re-enable flow. Both exercise a second reopen instead. The plugin suite now tests listing and unprepared workflow dependencies in place of the old direct refusal and dependency inventory cases. No coverage credit is given for the removed checks. The disabled-plugin creation assertion survives. The content and plugin arms share one executable per state. The two Goal executables differ in test fixtures only. Both use the same dependency binaries. The standalone types build enables `rustx-process-supervisor/test-support` for its process observer.

[Prior hashes and IDs](prior.json) record `df613417c`. [Current manifest](manifest.json) includes the corresponding `inputs`, change flags, exact revisions, build artifacts, tools and realized order. `inputs.py` hashes recursive Git tree listings for `src`, `crates` and `build.rs` (a conservative production superset including inline tests), the focused check paths and dependency manifests. The production path digest covers the three edited files in every state. `paired_sources` hashes the actual source and crate files, root manifests and build script after patching. The packer checks equality between Goal arms within each state. Selection hashes sorted clean IDs by suite, mode, case and binary. Execution includes tool versions, host, test arguments, timeout, seed and schedule with suite labels normalized. Production, checks, selection and execution changed. Cargo manifests, toolchain, lockfile, witness snippets and normalized schedule stayed fixed. The execution change includes reducing Cargo jobs from four to three. Every port cell ran again. These local measurements include cache and host contention and do not estimate CI costs.

## Historical qualification

All six original witness logs are retained as `prior-qual-h*`. The five historical test binaries and four December companions matched their archived SHA-256 values. The #671 parent is the #672 fix. The earlier builds used four jobs. Only those historical builds were reused. Each historical witness ran again against its pinned tree, with unchanged witness source and lockfile. #366 left the matching Goal Active, #671 rejected retained bytes with `ReadCutExpired`, and their fixes passed. The pending-read control establishes rejection of `inbound.pending` through the API, where the fixed version labels this domain invalid.

#672 is intermittent on the historical parent. The original witness observed `[true, true]` after disabling the plugin. Of ten new runs, only run seven observed that violation. All ten fixed runs returned `[true, false]`. The old transaction starts background application work before Session creation. This witness does not control that order. Qualification records whether the historical violation occurred and the fix passed throughout. The port scoring rule still requires both matching faulty repetitions and both clean controls. `repeat2` through `repeat10` supplement the first `qual-h672` pair. Separate diagnostics used one CPU (`single`), the original binary paths (`original`) and current companions (`common`). The original path reproduced the violation once in two attempts. Current companions rejected the historical protocol before admission on both sides. The replay uses December companions for December fixtures and current companions for the ports. A fresh run can observe a different frequency. `historical_672` lists every outcome. If no parent run reproduces the violation, a fixed run fails or an unexpected diagnostic occurs, the script marks #672 unqualified and reports `?` in both modes. It never fills a missing observation from the prior archive.

## Evidence format

[Commands](commands.jsonl.gz) store JSON lines with argv, source directory, extra environment, Unix start nanoseconds, elapsed milliseconds, peak KiB, exit code, log SHA-256 and complete output on first occurrence of each hash. Absolute paths describe the original machine. Replays use the chosen scratch directory. Each schedule row gives repetition, PR, mode, suite and fault (zero means clean). Each `s` command adds the binary or trace arm. `list-` retains the last inventory of each binary. `qual-` witnesses never score. Discovery withholds entire mixed tests where setup and expectations depend on a fix. Public later equivalents can still leak information. No inference about independent discovery or historical CI follows from these focused runs.
