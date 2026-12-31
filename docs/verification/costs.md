# Verification costs for #757

## Hosted FULL comparison

The [attempts and critical paths](full/README.md) separate wall time from runner minutes. The sole successful matched cold B/C pair saved 1,009 seconds of wait and 105.6 runner minutes. Neither cache state has a successful A/C pair. The estimates below use a different local workload and cannot fill that gap.

## What the runs measure

The [frozen command selection](../../test-support/study/commands.md) compares the same modification to `web-console/src/presentation/agent/toolCss.ts` in the two planners. A pull request selects FAST. A push selects FULL. [Raw commands, policy outputs, test IDs, times and memory](../../test-support/study/results/costs.json) cover the affected Linux commands only. [Reproduction](../../test-support/study/README.md#run-the-full-comparison) uses the same environment for each matched pair. The published measurements shared a Linux x86-64 workstation with other builds.

FAST runs the Web observation selection. FULL adds image and response tests, native signal and cancellation checks, and lifecycle models. The combined FULL selection at `da5a43e83` also runs Fleet, two new model pairs, eight native trace comparisons, three member witnesses, Loom and Verus. Earlier models include the separate request-input and durable runners. Main also changed while the PR was open. For example, #754 expanded SettingsReset. A difference between baseline and combined includes those upstream changes. Only the within-revision omissions isolate the named selections.

Each command contributes its measured elapsed seconds to every arm that includes it. Adding these seconds gives the serial time for that selection. Dividing by 60 gives summed process minutes. Shared work runs once per matched block. Concurrent jobs mean those totals cannot predict GitHub wall time. Peak KiB is the largest GNU time maximum RSS for a command, which does not include simultaneous memory in other jobs. Staging is the measured native companion preparation. Other commands include their own compilation and startup. Tool installation, checkout and dependency downloads are outside the block.

Rust cold runs use fresh target directories and warm runs reuse the matching target. The fixed image subset has its own target. Each Web revision, profile, selection and repetition uses a private Vite cache directory, empty for cold and reused for warm. An earlier trial with cache disabled on cold runs was excluded because it could not warm the matching cache. Model runs start fresh Java and Lean processes. Their second pass can reuse filesystem pages. No runs flush the machine's page cache or package stores.

## Profile measurements

### PR head `4dbc01445`

[Raw records for this rerun](../../test-support/study/results/costs-4dbc01445.json) measure the baseline `c23cfb615` and the PR head `4dbc01445` again on the same workstation on 2026-12-30. The head's planner selects FULL for the same `toolCss.ts` push. Verus is no longer part of that selection and runs only on demand in the [Verus workflow](https://github.com/Caismis/rustX/blob/4dbc01445/.github/workflows/verus.yml). Loom now builds the separate `rustx-loom` crate through the current `test-support/verify_loom.py`. The rerun therefore has no `proof` lane. It also skipped the `capture` lane, so it has no protocol omission. The head runs ten native trace comparisons. The five lanes ran at the same time, each with three Cargo jobs, using Java 25.0.5. Installing the locked dependencies and building the Web host took 3.97 seconds with a populated package store and is outside the table.

| Profile | Cache | Arm | Seconds (both repetitions) | Median minutes | Median staging s | Max KiB |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| FAST | cold | baseline | 4.532, 4.223 | 0.07 | 0.00 | 495,044 |
| FAST | cold | head | 6.189, 3.973 | 0.08 | 0.00 | 506,280 |
| FAST | cold | Without fast-check | 5.739, 4.122 | 0.08 | 0.00 | 507,292 |
| FAST | warm | baseline | 4.026, 4.273 | 0.07 | 0.00 | 493,712 |
| FAST | warm | head | 4.626, 3.871 | 0.07 | 0.00 | 548,804 |
| FAST | warm | Without fast-check | 5.732, 4.022 | 0.08 | 0.00 | 503,996 |
| FULL | cold | baseline | 280.123, 296.037 | 4.80 | 24.72 | 1,742,384 |
| FULL | cold | head | 1572.854, 1359.976 | 24.44 | 33.15 | 18,892,156 |
| FULL | cold | Without Proptest | 1561.671, 1368.151 | 24.42 | 33.15 | 18,892,156 |
| FULL | cold | Without fast-check | 1572.599, 1359.675 | 24.44 | 33.15 | 18,892,156 |
| FULL | cold | Without Loom | 1555.777, 1344.06 | 24.17 | 33.15 | 18,892,156 |
| FULL | warm | baseline | 114.482, 126.864 | 2.01 | 0.34 | 496,440 |
| FULL | warm | head | 195.757, 182.487 | 3.15 | 0.36 | 625,808 |
| FULL | warm | Without Proptest | 195.707, 182.487 | 3.15 | 0.36 | 625,808 |
| FULL | warm | Without fast-check | 195.515, 182.345 | 3.15 | 0.36 | 625,808 |
| FULL | warm | Without Loom | 195.492, 182.168 | 3.15 | 0.36 | 625,808 |

The head's FULL selection took more summed process time than the baseline in both repetitions at both cache states. On cold runs the native trace build and comparisons took 1,053.062 and 896.925 seconds, most of the difference. Their 18,892,156 KiB is the largest maximum RSS of any command. The three member witnesses took a further 114.086 and 109.688 seconds. Loom took 17.077 and 15.916 seconds cold, including its build, and 0.265 and 0.319 seconds warm. On warm runs most of the difference comes from the larger set of earlier models, 161.868 and 143.834 seconds against 105.256 and 117.692. Fleet added about 8.5 seconds and the two new pairs about 4.4 seconds.

These are summed serial process times on one local workstation. They do not give GitHub wall time or runner minutes. Other work shared the workstation, and the five lanes competed with each other for CPU during cold builds. Each cell has two repetitions. The cold baseline took 280.123 and 296.037 seconds here against 1,050.141 and 832.43 in the earlier measurement below, so compare arms only within the same measurement. The rerun says nothing about the cost of the on-demand Verus workflow.

### Earlier measurement at `da5a43e83`

This measurement predates both changes above. Its combined arm includes Verus and the earlier Loom harness, which built `rustx-process-supervisor` and `rustx` under `--cfg rustx_loom`.

The table gives two observed serial times per cell. The median of two is descriptive. There are too few independent repetitions to estimate a P95 or infer a direction. The clean selections have no expected faulty production or actionable failure. Fault yield for these clean commands is unavailable. Search is inapplicable to both profiles. FAST has no Rust, proof, scheduler or protocol omission. The matched controls and the historical selections have separate denominators.

| Profile | Cache | Arm | Seconds (both repetitions) | Median minutes | Median staging s | Max KiB |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| FAST | cold | baseline | 11.106, 8.565 | 0.16 | 0.00 | 605,544 |
| FAST | cold | combined | 14.934, 7.854 | 0.19 | 0.00 | 612,156 |
| FAST | cold | Without fast-check | 8.924, 7.914 | 0.14 | 0.00 | 565,420 |
| FAST | warm | baseline | 10.113, 9.191 | 0.16 | 0.00 | 622,224 |
| FAST | warm | combined | 9.335, 7.487 | 0.14 | 0.00 | 593,072 |
| FAST | warm | Without fast-check | 7.016, 8.109 | 0.13 | 0.00 | 572,180 |
| FULL | cold | baseline | 1050.141, 832.43 | 15.69 | 66.39 | 1,731,340 |
| FULL | cold | combined | 7323.824, 4121.08 | 95.37 | 56.46 | 18,690,292 |
| FULL | cold | Without Proptest | 7312.671, 3996.178 | 94.24 | 56.46 | 18,690,292 |
| FULL | cold | Without fast-check | 7325.079, 4120.837 | 95.38 | 56.46 | 18,690,292 |
| FULL | cold | Without Loom | 5483.348, 2852.64 | 69.47 | 56.46 | 18,690,292 |
| FULL | cold | Without Verus | 6244.149, 3174.61 | 78.49 | 56.46 | 18,690,292 |
| FULL | cold | Without protocol | 5470.284, 3998.132 | 78.90 | 56.46 | 18,738,592 |
| FULL | warm | baseline | 488.236, 176.142 | 5.54 | 0.90 | 624,740 |
| FULL | warm | combined | 1197.515, 527.859 | 14.38 | 0.80 | 4,343,692 |
| FULL | warm | Without Proptest | 1197.747, 528.164 | 14.38 | 0.80 | 4,343,692 |
| FULL | warm | Without fast-check | 1198.233, 527.567 | 14.38 | 0.80 | 4,343,692 |
| FULL | warm | Without Loom | 1194.883, 523.534 | 14.32 | 0.80 | 4,343,692 |
| FULL | warm | Without Verus | 758.796, 236.836 | 8.30 | 0.80 | 631,352 |
| FULL | warm | Without protocol | 1151.634, 516.125 | 13.90 | 0.80 | 4,343,692 |

The combined FULL selection took more summed process time in both repetitions at both cache states. Cold runs include separate Rust builds for instrumented Loom, native traces and proofs. Verus still took 438.719 and 291.023 seconds on warm runs. The protocol omission ran all eight native histories and three member witnesses in its own target directory. Its first cold capture took 1,081.781 seconds while the corresponding trace run took 2,860.740 seconds under heavy concurrent compilation. That gap includes different build contention. It cannot isolate comparator time. The FAST cold observations disagree on direction.

## Isolated Loom check

`rustx-loom` builds three schedules from the same signal, output transition and resume guard files that the native runtime uses. In one local Linux run with Rust 1.100.0, two Cargo jobs, a populated registry and an empty target, GNU time measured 20.18 seconds and 296,516 KiB maximum RSS. After removing only the harness build, Cargo rebuilt just `rustx-loom` and ran all three checks in 0.48 seconds with 178,480 KiB maximum RSS. Both commands include compilation and execution. The native build was running concurrently. These observations do not estimate the change in hosted FULL time.

```sh
export CARGO_TARGET_DIR=$(mktemp -d) CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=2
/usr/bin/time -v python3 -B test-support/verify_loom.py
cargo clean -p rustx-loom
/usr/bin/time -v python3 -B test-support/verify_loom.py
```

Three separate mutations confirmed that the unchanged test IDs exercise the shared files. Giving a child an independent commit gate produced a Loom causality violation. Discarding an accepted output broke the terminal-state assertion. Treating a single reservation as idle broke the activity assertion. All three passed after restoring the files. The full registry test checks activity before, during and after a cancelled resume. The concrete schema checks remain in the native workflow tests.

## Historical commands

The [family summary](../../test-support/study/results/history.json) includes both randomized repetitions. The denominator for yield is the sum of focused command times, including clean controls, faults and unscored attempts. Each detected family counts once. Setup and qualification are outside this sum. The three lanes record builds separately in [client setup](../../test-support/study/client/rust-setup.json), [runtime receipts](../../test-support/study/runtime/README.md#evidence-and-limits) and [durable commands](../../test-support/study/durable/commands.jsonl.gz). The original #718 fix build duration and RSS are unavailable.

| Mode | Selection | Commands | Seconds by repetition | Process min | Median s | P95 s | Peak KiB | Families/min |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Retention | Baseline | 40 | 129.30, 143.75 | 4.551 | 3.92 | 20.31 | 636,076 | 1.76 |
| Retention | Combined | 48 | 123.71, 115.63 | 3.989 | 1.46 | 16.40 | 668,740 | 2.01 |
| Discovery | Baseline | 36 | 98.85, 92.11 | 3.183 | 1.12 | 23.73 | 628,044 | 0 |
| Discovery | Combined | 40 | 89.29, 89.69 | 2.983 | 1.13 | 15.48 | 678,928 | 0 |

Host contention varied between commands. Both arms found the same eight families with their regressions. These rates support no speed or yield improvement claim.

`shortestMatchingCommandSeconds` is the shortest duration among commands that reproduce a scored violation. It cannot recover when the first diagnostic appeared in a concurrent run. Per-command median and nearest-rank P95 describe the observed mixture of commands, including fast repeated libtest invocations. They do not estimate a tail for whole runs. The conflicting repetitions on #682 discovery count toward time and receive no detection credit.

## Scheduled search

The [search records](../../test-support/study/results/fuzz.json) pin the eleven starting files, five instrumented binaries, seed 757, 4,096-byte limit and 900-second budget per target. Each target got its own initial corpus copy in both repetitions. Building all five together took 887.843 seconds and the ordinary decoder regression command took 67.827 seconds. GitHub builds each scheduled job separately. No clean search found a new failing input. The first actionable failure on clean production is unavailable. The synthetic EOF control is separate from discovery yield.

| Target | Replay seconds | Search seconds | Peak search KiB |
| --- | ---: | ---: | ---: |
| Execution protocol | 0.326, 0.166 | 901.729, 901.456 | 654,940 |
| Incremental UTF-8 | 0.421, 0.171 | 902.137, 901.595 | 744,660 |
| Model response | 0.117, 0.220 | 901.603, 901.332 | 604,760 |
| Code Mode wire | 0.368, 0.221 | 901.257, 901.229 | 355,820 |
| Text edits | 0.065, 0.173 | 901.234, 901.258 | 391,804 |

Median summed time across the five targets was 0.019 process minutes for replay and a further 75.124 for search. On the synthetic mutation both corpus replays passed, both fresh searches failed, and both executions of the single saved byte `df` reproduced the violation. The five native regression checks passed before and after injection.

## GitHub observations

The [baseline logs](replay.md) give FAST at 21m22s and 44.13 runner minutes, and FULL at 37m31s and 281.33 runner minutes. The revisions and job sets differ. [The first PR run](https://github.com/Caismis/rustX/actions/runs/52217654730) at `df613417c` took 50m29s and 381.55 runner minutes. Its Web sidebar test exceeded five seconds. The same file passed locally. A later [quality job](https://github.com/Caismis/rustX/actions/runs/52224778062/job/161498861511) hit its 15-minute limit compiling all features. The job now allows 25 minutes and keeps both Clippy runs and rustdoc.

The [first rebased run](https://github.com/Caismis/rustX/actions/runs/52239731630) stopped at the Web type check because the profile schema no longer contained `agent.tools`. A local browser trace showed that a removed guidance switch also blocked the reset scenario. Both checks now use the workspace time preference. The saved reset still has to survive reload. The [next Web run](https://github.com/Caismis/rustX/actions/runs/52242956747/job/161563995696) exposed a separate Fleet test race. Delaying the roster response by 120 ms reproduced the failed recipient selection. The test now waits for an empty, enabled editor before composing the next message. The same delayed replay and all nine Fleet tests passed. A superseded or failed run cannot satisfy the merge gate. These individual observations do not establish a change in median cost or reliability.
