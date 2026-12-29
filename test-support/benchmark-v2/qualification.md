# Public qualification for Benchmark v2

Of 26 [registered candidates](public.tsv) examined, 22 reproduced the registered failure on both the affected revision and the production port. Fourteen qualify for Track 1 and eight for Track 2. Each of the 25 candidates with ports ran twice in each of four cells. The four exclusions below remain visible. These external witnesses give neither suite detection credit. The other 18 nominations stay in the registration.

| Track | Case | Observed failure | Evidence |
| --- | --- | --- | --- |
| 1 | #690 `mcp` | Failed retirement allows a second handshake and loses the close failure during drain. | [Runtime witnesses](archived/README.md) |
| 1 | #158 `subagent` | A child records runtime shutdown as a user cancellation. | [Runtime witnesses](archived/README.md) |
| 1 | #671 `trajectory` | A pending mutation expires a retained immutable content read. | [Durable witnesses](archived/README.md) |
| 1 | #672 `plugins` | A session loads a disabled plugin. Historical reproduction varies across runs. | [Durable witnesses](archived/README.md) |
| 1 | #718 `execution` | After a page expires, a fresh read encounters a closed execution context. | [Session recovery](archived/README.md) |
| 1 | #165 `empty-calls` | A tool-call finish with zero complete calls is accepted. | [Provider replay](provider/README.md) |
| 1 | #118 `overflow` | An overflow stops the turn without recovery. | [Provider replay](provider/README.md) |
| 1 | #653 `heartbeat` | An SSE comment fails to signal progress. | [Provider replay](provider/README.md) |
| 1 | #639 `launcher` | The requested workspace never appears in the catalog. | [Launcher replay](launcher/README.md) |
| 1 | #646 `checkpoint` | Reopening SQLite loses access to the 15,500-byte message. The 13,000-byte control remains reachable. | [SQLite runs](checkpoint/results.json) |
| 1 | #658 `web` | Initialization retry never reaches the wire with two detaches outstanding. The one-detach control succeeds. | [Web commands](web/results/runs.jsonl) and [inputs](web/results/inputs.json) |
| 1 | #757 `feed` | Moving one more byte into the read containing a limit-sized change loses `file-界` and leaves settlement unknown. | [Web commands](web/results/runs.jsonl) and [exclusions](web/qualification.json) |
| 1 | #757 `watch` | A child file created after the directory replacement produces no change notification. | [Linux native runs](watch/evidence.json) |
| 2 | #625 `scan` | A new read submitted during reply publication runs on the backup despite a completed primary read. | [Worker observations](scan/runs.jsonl) |
| 2 | #609 `lock` | Cancellation loses a parked attempt after a panic. | [Runtime replay](ownership/README.md) |
| 2 | #609 `reconcile` | A stale ownerless probe retires a live scheduled claim. | [Runtime replay](ownership/README.md) |
| 2 | #609 `compaction` | Admission remains busy after the waiter observes the join. | [Runtime replay](ownership/README.md) |
| 2 | #503 `draft` | A confirmed upload receipt goes to the second submission after reconnect. | [TUI payloads](tui/evidence.json) |
| 2 | #519 `uncertain` | An unrecorded configuration commit reports that the previous configuration was kept. | [TUI labels](tui/evidence.json) |
| 1 | #631 `projection` | The live trace returns no records even though the authoritative read has two. | [Web commands](web-main/results/runs.jsonl) |
| 2 | #545 `deletion` | The permissions form submits an MCP write with `authored` set to null. | [Branch commands](web-branch/results/runs.jsonl) |
| 2 | #568 `gesture` | A refresh during pointer input selects the callback from menu opening instead of the one active at press. | [Branch commands](web-branch/results/runs.jsonl) |

**Excluded from scoring.** [#692 reset](web-main/qualification.json) restored the editable override on the affected revision. [#568 scope](web-branch/qualification.json) preserved the workspace list after a late response on the affected revision. Its original regression also passed twice on the parent. Keep both synthetic failures separate from historical escapes.

**Different violation.** [#366 Goal](archived/README.md) left the newer revision active on every run. The affected and ported versions failed to pause the *same* revision. This does not establish the registered failure of pausing a newer revision.

**Historical only.** For [#545 truncation](truncation/runs.jsonl), both runs on `24e3057aa` built a prompt with `界` at byte 8,188, then panicked at the 8,192-byte cut when the character began at byte 8,191. Both runs on `8d3bcb7a5` completed both prompts. [The later redesign](https://github.com/Caismis/rustX/commit/90f820660) rejects oversize arguments before constructing the prompt. Restoring the old truncation would also change the contract for incomplete arguments. This candidate has no comparable fault port. It remains outside both scores.

## Reproduction

Use a full checkout on Linux with Rust 1.100.0, GNU time, timeout, Node 24 and Corepack with pnpm 11.13.1. The Web replay uses offline frozen installs. Populate the pnpm store for `web-console`, `tui` and `protocol/app-server` at the revisions in [inputs](web/results/inputs.json) and install the native Host build prerequisites. Run from the repository root.

```sh
v=test-support/benchmark-v2
python3 -B "$v/verify.py"
python3 -B "$v/qualification.py"
out=$(mktemp -d)
python3 -B "$v/truncation/replay.py" "$out/truncation"
python3 -B "$v/scan/replay.py" "$out/scan"
CARGO_BUILD_JOBS=3 python3 -B "$v/checkpoint/run.py" "$out/checkpoint"
mkdir "$out/watch"
python3 -B "$v/watch/run.py" "$out/watch"
python3 -B "$v/web/qualify.py" "$PWD" "$out/web"
python3 -B "$v/tui/run.py" "$out/tui.json"
```

The first two commands check the registration, Git pairs, input hashes and saved observations. The remaining commands rerun the witnesses. The 1,200 second timeout applies per focused command. The files report local wall time and GNU time peak RSS in KiB. TUI measures first failure at the witness diagnostic using Node uptime. Web measures it at the first failing output line. The Linux test reports its wait failure at command exit. Setup and command times can vary with cache and host load. These runs do not measure FULL costs.

Both additional Web commands currently exit 1 after completing every cell. Inspect `runs.jsonl` for the two exclusions above. A different signature or missing run requires investigation. The shared runner uses port `4a11843da` and frozen installs with registry access when necessary.

```sh
python3 -B "$v/web_cases.py" main "$out/main"
python3 -B "$v/web_cases.py" branch "$out/branch"
bash "$v/web-branch/check-scope.sh" "$out/scope"
```

## Owner results

Both TUI cases retained detection on both arms. Neither arm detected either without the withheld checks. See the [32 full owner runs](tui/trials.md). The [launcher comparison](launcher/README.md) lacks a complete Web run. Its dev results alone cannot score the family.

## Port and exclusion boundaries

The first Web and TUI ports use `f6cbade13`. The production watcher port uses `5b913c467`. `qualification.py` checks the Web and TUI sources against their pinned revisions and checks the watcher against the checkout. The feed already failed on `f6cbade13`. Its clean control applies [the registered reference](feed-reference.patch), now also in `a39376a04`. The limit counts JavaScript string units including the newline. Keep the external witness out of scoring. Withhold the replacement boundary regression and its old expectation during discovery.

The [scan witness](scan/witness.rs) holds the first read until a waker is registered. The waker submits a second read synchronously when the first reply becomes available. The test compares OS thread identities. This fixes the observation point without a timing assumption. The [fault port](scan/fault.patch) on `4866c45d9` publishes before releasing the worker. Withhold the fix-derived `dead_primary_scan_worker_falls_back_to_backup_and_is_not_reclaimed` on both discovery arms. No full root score is available.

The [checkpoint witness](checkpoint/witness.rs) reuses the repaired message builder and commit fixture on both historical revisions. It closes and reopens the database before reading the persisted header. It accepts an inline display, an unloaded blocks frontier or a payload binding. The [port](checkpoint/fault.patch) removes both out-of-line recapture and frontier installation on `4866c45d9`. Removing only recapture in the earlier pilot left a working frontier. The witness checks the header contract. It does not render a client or check every prepared transcript path.

The Linux witness uses the real `notify` backend. It moves the replacement into place immediately before registering the parent, observes the directory change, then writes a child file. The affected build reports only the first change. The production port replaces the pre-test section of the watcher with its historical version and checks that section by digest. The scheduling hook and witness exist only in disposable checkouts. The first setup attempted an archive from a subdirectory, failed before compilation and produced no observation.

The terminal witness uses two scripted peers and a synthetic upload receipt. It checks the ordered `turn/start` payloads and the intervening editor text. The second witness compares the full and compact status labels against an ordinary failed-write control. For discovery the draft patch withholds 14 structured regressions and 21 later cases sharing the upload fixture. The status patch removes the uncertain test and restores the earlier application factory. The [inventory](tui/inventory.mjs) captures test registrations without running test bodies. Both sides have identical removals. Generic Session-switch tests remain a possible indirect source of coverage. The [pilot log](tui/pilots.json) and [Web setup failures](web/qualification.json) record preliminary attempts separately. The final client replays install frozen dependencies in fresh directories.
