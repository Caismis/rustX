# Public qualification for Benchmark v2

Five of the [registered candidates](public.tsv) reproduced the same failure on their affected revision and on the production port. Each of the four cells ran twice per case. All 20 faulty executions exhibited the expected violation and all 20 repaired executions passed. These external witnesses select eligible cases. They give neither suite detection credit. The other 39 nominations remain in the registration and outside these results.

| Track | Case | Observed failure | Evidence |
| --- | --- | --- | --- |
| 1 | #658 `web` | Initialization retry never reaches the wire with two detaches outstanding. The one-detach control succeeds. | [Web commands](web/results/runs.jsonl) and [inputs](web/results/inputs.json) |
| 1 | #757 `feed` | Moving one more byte into the read containing a limit-sized change loses `file-界` and leaves settlement unknown. | [Web commands](web/results/runs.jsonl) and [exclusions](web/qualification.json) |
| 1 | #757 `watch` | A child file created after the directory replacement produces no change notification. | [Linux native runs](watch/evidence.json) |
| 2 | #503 `draft` | A confirmed upload receipt goes to the second submission after reconnect. | [TUI payloads](tui/evidence.json) |
| 2 | #519 `uncertain` | An unrecorded configuration commit reports that the previous configuration was kept. | [TUI labels](tui/evidence.json) |

## Reproduction

Use a full checkout on Linux with Rust 1.100.0, GNU time, timeout, Node 24 and Corepack with pnpm 11.13.1. The Web replay uses offline frozen installs. Populate the pnpm store for `web-console`, `tui` and `protocol/app-server` at the revisions in [inputs](web/results/inputs.json) and install the native Host build prerequisites. Run from the repository root.

```sh
v=test-support/benchmark-v2
python3 -B "$v/verify.py"
python3 -B "$v/qualification.py"
out=$(mktemp -d)
mkdir "$out/watch"
python3 -B "$v/watch/run.py" "$out/watch"
python3 -B "$v/web/qualify.py" "$PWD" "$out/web"
python3 -B "$v/tui/run.py" "$out/tui.json"
```

The first two commands check the registration, Git pairs, input hashes and saved observations. The remaining commands rerun the witnesses. The 1,200 second timeout applies per focused command. The files report local wall time and GNU time peak RSS in KiB. TUI measures first failure at the witness diagnostic using Node uptime. Web measures it at the first failing output line. The Linux test reports its wait failure at command exit. Setup and command times can vary with cache and host load. These runs do not measure FULL costs.

## Port and exclusion boundaries

The Web and TUI ports use `f6cbade13`. The production watcher port uses `5b913c467`. `qualification.py` compares those repaired inputs with the checkout. The feed already failed on `f6cbade13`. Its clean control applies [the registered reference](feed-reference.patch), now also in `a39376a04`. The limit counts JavaScript string units including the newline. Keep the external witness out of scoring. Withhold the replacement boundary regression and its old expectation during discovery.

The Linux witness uses the real `notify` backend. It moves the replacement into place immediately before registering the parent, observes the directory change, then writes a child file. The affected build reports only the first change. The production port replaces the pre-test section of the watcher with its historical version and checks that section by digest. The scheduling hook and witness exist only in disposable checkouts. The first setup attempted an archive from a subdirectory, failed before compilation and produced no observation.

The terminal witness uses two scripted peers and a synthetic upload receipt. It checks the ordered `turn/start` payloads and the intervening editor text. The second witness compares the full and compact status labels against an ordinary failed-write control. For discovery the draft patch withholds 14 structured regressions and 21 later cases sharing the upload fixture. The status patch removes the uncertain test and restores the earlier application factory. The [inventory](tui/inventory.mjs) captures test registrations without running test bodies. Both sides have identical removals. Generic Session-switch tests remain a possible indirect source of coverage. The [pilot log](tui/pilots.json) and [Web setup failures](web/qualification.json) record preliminary attempts separately. The final client replays install frozen dependencies in fresh directories.
