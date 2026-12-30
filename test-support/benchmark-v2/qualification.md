# Public qualification for Benchmark v2

The [#757 review](https://github.com/Caismis/rustX/issues/757#issuecomment-8171864975) specified minimum counts of **scorable** defects. The [frozen list](public.tsv) already includes the expansion. A candidate must first reproduce its registered failure on the affected history and on a comparable fault port. Scoring then requires the complete owner suites on both sides. An external witness alone gives neither suite detection credit.

| Cohort | Registered | Qualified | Excluded | Minimum scorable |
| --- | ---: | ---: | ---: | ---: |
| Main line | 24 | 20 | 4 | 20 |
| Branch fixes | 20 | 14 | 6 | 15 |

The main line includes three separate #415 contracts, two #692 contracts and both defects found during #760. The scan fix in #625 occurred before merge, so it counts only in Track 2. The [selection record](README.md#public-selection) explains why #465, #638 and #652 did not enter the main-line sample.

Track 2 includes all 15 commits named in the review and five more cases covering catalog gestures, permission reminders, batch failure, preflight and scoped transfers. The [two sealed batches of eight](sealed.tsv) and the [evolution tasks](evolution.tsv) remain separate. The registration prohibits replacing cases based on outcomes.

## Qualified cases

| Track | Case | Observed failure | Evidence |
| --- | --- | --- | --- |
| 1 | #690 `mcp` | Failed retirement allows a second handshake and loses the close failure during drain. | [Runtime witnesses](archived/README.md) |
| 1 | #158 `subagent` | A child records runtime shutdown as a user cancellation. | [Runtime witnesses](archived/README.md) |
| 1 | #366 `goal` | Interrupting a live attempt after editing its Goal pauses the newer revision. | [Adoption and interrupt](goal/README.md) |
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
| 1 | #415 `resume` | A resumed child receives Delegate and its message reaches the model after the caller was cancelled before the ownership append. | [Caller cancellation](resume/README.md) |
| 1 | #415 `recovery` | After parent death, the recovered Agent keeps its activation and cannot complete wait or shutdown. | [Reopen results](recovery/runs.jsonl) |
| 1 | #692 `bootstrap` | A job owner conflict leaves both the tool runtime and capability coordinator bound. | [Ownership flags](bootstrap/runs.jsonl) |
| 1 | #472 `schema` | The questionnaire diagnostic echoes a submitted value and omits the path to the malformed field. | [Diagnostic checks](schema/runs.jsonl) |
| 1 | #742 `image` | Reattaching after a turn with 50 frozen 435-pixel PNGs exhausts the checkpoint audit deadline. The 8-pixel control reattaches. | [Reconnect results](image/runs.jsonl) |
| 2 | #568 `reminders` | A new permission reminder appears in the system prompt and is absent from committed User context. | [Request and history](reminders/runs.jsonl) |
| 2 | #545 `named-target` | A policy for one named Agent also applies to the sibling with no override. | [Both target orders](named-target/runs.jsonl) |
| 2 | #580 `promotion` | A pending Bash preview delays publication of an accepted background job. | [Client replay](promotion/README.md) |
| 2 | #545 `failure` | Cancellation masks a failed SQLite tool-result commit. | [Batch results](failure/runs.jsonl) |
| 2 | #545 `preflight` | A rejected call forces an independent tool to wait for a parked sibling. | [Completion order](preflight/runs.jsonl) |
| 2 | #625 `scan` | A new read submitted during reply publication runs on the backup despite a completed primary read. | [Worker observations](scan/runs.jsonl) |
| 2 | #545 `redirects` | A Bash command that reads `/dev/tcp` or `/dev/udp` through an argument or an input redirect is classified read-only. | [Socket paths](redirects/runs.jsonl) |
| 2 | #609 `lock` | Cancellation loses a parked attempt after a panic. | [Runtime replay](ownership/README.md) |
| 2 | #609 `reconcile` | A stale ownerless probe retires a live scheduled claim. | [Runtime replay](ownership/README.md) |
| 2 | #609 `compaction` | Admission remains busy after the waiter observes the join. | [Runtime replay](ownership/README.md) |
| 2 | #503 `draft` | A confirmed upload receipt goes to the second submission after reconnect. | [TUI payloads](tui/evidence.json) |
| 2 | #519 `uncertain` | An unrecorded configuration commit reports that the previous configuration was kept. | [TUI labels](tui/evidence.json) |
| 1 | #631 `projection` | The live trace returns no records even though the authoritative read has two. | [Web commands](web-main/results/runs.jsonl) |
| 2 | #545 `deletion` | The permissions form submits an MCP write with `authored` set to null. | [Branch commands](web-branch/results/runs.jsonl) |
| 2 | #568 `gesture` | A refresh during pointer input selects the callback from menu opening instead of the one active at press. | [Branch commands](web-branch/results/runs.jsonl) |

## Exclusions and earlier trials

**Web controls.** [#692 reset](web-main/qualification.json) restored the editable override on the affected revision. [#568 scope](web-branch/qualification.json) preserved the workspace list after a late response on the affected revision. Its original regression also passed twice on the parent. Keep both synthetic failures separate from historical escapes.

**Goal recovery.** The [earlier #366 probe](archived/README.md) killed and reopened the process. It reproduced a missing pause for an unchanged Goal. Only the [live attempt](goal/README.md) reproduced the registered failure of pausing a newer revision. Count #366 once.

**Resumed delivery.** The [earlier #415 trial](resume/earlier/README.md) cancelled the activation after the ownership append. Every new child received Cancel and no resumed request reached the model. Only the [caller cancellation trial](resume/README.md) reproduced delivery. Count `resume` once.

**Retired readiness contract.** The [#503 repair](https://github.com/Caismis/rustX/blob/0f575af79/src/local_runtime/configuration/application/worker.rs#L245-L258) preserves completed discovery for manual adoption when a configuration change reverses. [The startup redesign](https://github.com/Caismis/rustX/blob/06c6b7c46/docs/issue-499/README.md#L1-L14) retired that step. The [port](https://github.com/Caismis/rustX/blob/4866c45d9/src/capabilities/coordinator/readiness.rs#L79-L100) refreshes expired or unavailable catalogs under the current source authority. It has no matching manual adoption step. Exclude `readiness` at contract review, with no replay observations.

**Copy between scopes.** The [#568 witness](transfer/witness.rs) copies an MCP definition into a workspace. Both histories prevented copying over a dependency selected by its owning scope. When only the other scope selected the Workflow, [the parent still blocked the copy](transfer/runs.jsonl) and the repair allowed it. [#754](https://github.com/Caismis/rustX/commit/32626e8ef) replaced selection-based checks with checks of every catalog entry. The production port no longer distinguishes these selections, so this result stays historical.

**Live Workflow output.** The [#415 witness](output/witness.rs) stops polling the parent after delegation, returns a valid child result and checks the journal for `WorkflowAgentOutputCommitted` with the same child ID. It resumes the parent directly or first requests child cancellation after the commit. The caller received the exact result in both orders [twice on each history](output/runs.jsonl). Neither path returned `OutcomeUnknown`. The earlier pilot checked ordinary delivery only. Resume and post-crash recovery remain separate candidates.

**Read-only access.** The [#621 witness](schedule-read/witness.rs) persists an enabled schedule, closes the writer and opens a read-only connection. Both histories [returned the original summary and item twice](schedule-read/runs.jsonl). Only the parent installed temporary SQLite objects. That difference does not establish a read failure.

**Contract introduced by the change.** On the parent of #676, [guidance came from the current snapshot](https://github.com/Caismis/rustX/blob/9b451f772/src/capabilities/snapshot.rs#L328). The [existing rule](https://github.com/Caismis/rustX/blob/9b451f772/docs/invariants.md#L7744) persisted first-bound Named Agent catalogs across activations. [#674](https://github.com/Caismis/rustX/issues/674) proposed keeping the leading prompt stable, and [#676 added that requirement](https://github.com/Caismis/rustX/blob/7df4038ac/docs/invariants.md#L5290-L5295). Exclude `directory` at contract review. It has no replay observations.

**Historical only.** For [#545 truncation](truncation/runs.jsonl), both runs on `24e3057aa` built a prompt with `界` at byte 8,188, then panicked at the 8,192-byte cut when the character began at byte 8,191. Both runs on `8d3bcb7a5` completed both prompts. [The later redesign](https://github.com/Caismis/rustX/commit/90f820660) rejects oversize arguments before constructing the prompt. Restoring the old truncation would also change the contract for incomplete arguments. This candidate has no comparable fault port. It remains outside both scores.

**No comparable port.** For [#545 separators](separators/runs.jsonl), both runs on `4ef58c883` classified `pwd` followed by `rm -rf /` after a newline, a carriage return and newline, or `&` as read-only. Both runs on `819e220d4` classified all three as not read-only. The affected checker split the command on whitespace, so the destructive tail became arguments of `pwd`. [The parser-based walker](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/permission/bash/parse.rs#L75-L110) on `4866c45d9` separates commands while parsing and still rejects [the same commands](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/permission/bash/mod.rs#L260-L263). A fault there would be a new walker bug, so this result stays historical.

The [#545 binding witness](binding/witness.rs) authorizes a Plan mode Write to `PLAN.md`, then replaces it with a symlink to an existing outside file before the executor starts. Both runs on `fa517ba2a` wrote the outside file. Both runs on `7a64c1764` refused the write and left it untouched, and an unswapped control wrote `PLAN.md` on every run. [Later work](https://github.com/Caismis/rustX/commit/e5adb95e7) moved preparation to the Execution Client. [The port](https://github.com/Caismis/rustX/blob/4866c45d9/crates/confined-fs/src/mutation.rs#L265-L330) opens the file under a held parent directory without following symlinks, so it never writes through a link. Restoring the old resolution would change the contract, so [this result](binding/runs.jsonl) stays historical. The [pilot](binding/pilot.jsonl) used a conversation ID that the shared fixture rejects, and all four commands failed before the swap.

## Reproduction

Use a full checkout on Linux with Rust 1.98.1 and 1.100.0, GNU time, timeout, Node 24 and Corepack with pnpm 11.13.1. The Web replay uses offline frozen installs. Populate the pnpm store for `web-console`, `tui` and `protocol/app-server` at the revisions in [inputs](web/results/inputs.json) and install the native Host build prerequisites. Run from the repository root.

```sh
v=test-support/benchmark-v2
python3 -B "$v/verify.py"
python3 -B "$v/qualification.py"
out=$(mktemp -d)
python3 -B "$v/goal/replay.py" "$out/goal"
python3 -B "$v/truncation/replay.py" "$out/truncation"
python3 -B "$v/scan/replay.py" "$out/scan"
python3 -B "$v/output/replay.py" "$out/output"
python3 -B "$v/schedule-read/replay.py" "$out/schedule-read"
python3 -B "$v/recovery/replay.py" "$out/recovery"
python3 -B "$v/resume/replay.py" "$out/resume"
python3 -B "$v/bootstrap/replay.py" "$out/bootstrap"
python3 -B "$v/schema/replay.py" "$out/schema"
python3 -B "$v/preflight/replay.py" "$out/preflight"
python3 -B "$v/test_rust_witness.py"
python3 -B "$v/reminders/replay.py" "$out/reminders"
python3 -B "$v/named-target/replay.py" "$out/named-target"
python3 -B "$v/transfer/replay.py" "$out/transfer"
python3 -B "$v/failure/replay.py" "$out/failure"
python3 -B "$v/promotion/replay.py" "$out/promotion"
python3 -B "$v/image/replay.py" "$out/image"
python3 -B "$v/redirects/replay.py" "$out/redirects"
python3 -B "$v/separators/replay.py" "$out/separators"
python3 -B "$v/binding/replay.py" "$out/binding"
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

The [bootstrap witness](bootstrap/witness.rs) binds a job owner before constructing the conversation. Both histories report the same conflict. Only the affected revision retains the two earlier claims. The [port](bootstrap/fault.patch) skips rollback on that error. Withhold `late_job_owner_conflict_releases_both_runtime_claims` during discovery.

The [questionnaire witness](schema/witness.rs) first normalizes a valid question, then replaces one boolean with a marker string. It checks for the field path and the marker independently. The renamed tool also requires a question ID. The [port](schema/fault.patch) restores the raw deserialization error. Discovery must withhold the equivalent diagnostic checks in the native tool, scripted tests and provider tests.

The [preflight witness](preflight/witness.rs) parks the first tool for up to three seconds while waiting for the last tool to complete. Before release, it reads the last executor's invocation count and checks that dispatch and completion agree. After release, it requires exactly one invocation. A control omits the invalid middle call. Scheduler delays could affect the bounded wait, so the witness requires the control to finish early in every repetition. In the [first attempt](preflight/pilot.jsonl) the historical fixtures used Plan mode, so even the control timed out. The [fixture patch](full-access.patch) grants Full Access to both historical test drivers. It leaves production code unchanged. One restart stopped before setup because its directory already existed. A second stopped after the historical pair and the fault build because the launcher restarted the random sequence for each case. The next replay completed all eight tests but its audit could no longer find the fixture after the file moved. The final replay checks the shared patch digest and observes dispatch directly. It uses the manifest order and runs the clean port first. The [fault port](preflight/fault.patch) ends a concurrent group at a rejected slot.

The [recovery replay](recovery/replay.py) interrupts a native parent after child startup, waits for child exit and reopens the same session. The affected Agent stayed `Stopping`. With the settlement receipt withheld, the port reported `Unavailable`. Both retained the activation and failed wait and shutdown. Both controls released the activation and completed both operations. [Setup failures](recovery/failed-attempts.jsonl) include missing companions. The two valid fault trials used the built test executable after staging the companions. Reference setup included a suspended process. These timings cannot support cost claims.

The [reminder witness](reminders/witness.rs) checks the first model request and the committed history. A consumed reminder must appear in neither place. The [pilot](reminders/pilot.jsonl) shared a Cargo target with the named Agent build. Both port commands selected zero tests, so the entire pilot is excluded. The final run used a dedicated target. The shared Rust runner now locks its target across all cells. Use separate `CARGO_TARGET_DIR` directories for concurrent builds.

The [image witness](image/witness.rs) seeds eight requests that each freeze the same 50 PNGs, completes one live turn and reattaches a client to the running Host. The [fixture](image/fixture.patch) exposes the Host test driver to the witness on every revision and leaves production code unchanged. Each run first reattaches with 8-pixel images as a control. With 435-pixel images both affected runs and both fault runs failed with `checkpoint auxiliary audit deadline exhausted`, while the reference and clean runs reattached in about 10 seconds. The [fault port](image/fault.patch) applies the exact reverse of the #742 commit for 14 durable store and projection files on `4866c45d9`. The result depends on a deadline, so a slower host could change it. The [store-only pilot](image/pilot.rs) reopened SQLite and built a fresh checkpoint without the live audit deadline. All [12 pilot commands](image/pilot.jsonl) passed, so the pilot does not exercise reconnect and gives no qualification credit.

The [redirect witness](redirects/witness.rs) classifies three commands that open Bash socket paths, as an argument or as an input redirect, against a read-only control and an output redirect control. Both affected runs and both fault runs classified all three socket commands as read-only. The reference and clean runs classified them as not read-only. The [fault port](redirects/fault.patch) removes the socket path checks in [the redirect rule](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/permission/bash/io.rs#L75-L77) and [the argument rule](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/permission/bash/policy.rs#L24) on `4866c45d9`. The fix also rejected every input redirect, but [the port accepts `cat < README.md`](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/permission/bash/mod.rs#L339-L345), so the witness omits file input redirects.

The [named Agent witness](named-target/witness.rs) switches a single explicit Deny between two profiles. In both directions the selected profile keeps Deny. Only its sibling changes from Deny to Default after the fix. The history and port fixtures account for the change from `agent` to `profile` in the invocation. The witness checks the resulting decision.

The [batch witness](failure/witness.rs) injects a SQLite trigger after a foreground tool starts. Cancellation alone commits the tool result. A rejected insert alone reports `CanonicalCommit` and leaves no committed result. With both conditions present, the affected revision loses the error. The [port](failure/fault.patch) restores the unconditional cancellation branch. Both historical drivers use the same Full Access patch as the preflight witness. The first attempt expected SQLite's error text, which the store translates. It failed both historical controls and stopped before port observations. The final witness checks the error type and committed messages.

The [scan witness](scan/witness.rs) holds the first read until a waker is registered. The waker submits a second read synchronously when the first reply becomes available. The test compares OS thread identities. This fixes the observation point without a timing assumption. The [fault port](scan/fault.patch) on `4866c45d9` publishes before releasing the worker. Withhold the fix-derived `dead_primary_scan_worker_falls_back_to_backup_and_is_not_reclaimed` on both discovery arms. No full root score is available.

The [checkpoint witness](checkpoint/witness.rs) reuses the repaired message builder and commit fixture on both historical revisions. It closes and reopens the database before reading the persisted header. It accepts an inline display, an unloaded blocks frontier or a payload binding. The [port](checkpoint/fault.patch) removes both out-of-line recapture and frontier installation on `4866c45d9`. Removing only recapture in the earlier pilot left a working frontier. The witness checks the header contract. It does not render a client or check every prepared transcript path.

The Linux witness uses the real `notify` backend. It moves the replacement into place immediately before registering the parent, observes the directory change, then writes a child file. The affected build reports only the first change. The production port replaces the pre-test section of the watcher with its historical version and checks that section by digest. The scheduling hook and witness exist only in disposable checkouts. The first setup attempted an archive from a subdirectory, failed before compilation and produced no observation.

The terminal witness uses two scripted peers and a synthetic upload receipt. It checks the ordered `turn/start` payloads and the intervening editor text. The second witness compares the full and compact status labels against an ordinary failed-write control. For discovery the draft patch withholds 14 structured regressions and 21 later cases sharing the upload fixture. The status patch removes the uncertain test and restores the earlier application factory. The [inventory](tui/inventory.mjs) captures test registrations without running test bodies. Both sides have identical removals. Generic Session-switch tests remain a possible indirect source of coverage. The [pilot log](tui/pilots.json) and [Web setup failures](web/qualification.json) record preliminary attempts separately. The final client replays install frozen dependencies in fresh directories.
