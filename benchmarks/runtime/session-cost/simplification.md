# Reusing work inside one session

[Issue #774](https://github.com/Caismis/rustX/issues/774) asks which facts
a reader can reuse, what can change between reads and which checks must
survive a restart. The [ownership map](ownership.md) covers display and
execution. This review covers storage, Skill discovery and search.

## History and recovery

[Pi Durable](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/storage/store/storage.ts#L89)
commits related changes in one transaction. Its
[tool recovery policy](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/tool.ts#L281)
checks saved and current policy before replay. The comparison here concerns
behavior. The benchmarks run rustX on both sides.

The [SQLite mutation hook](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/mutations.rs)
reads one layout for each of three tables at installation. The previous
owners made seven layout queries. The same transaction now reads the schema
versions and checks triggers. A conversation update decodes the coordinates
of each row image once. Append validation, history and response pages still
invalidate independently. Changing a response outside a loaded prefix can
leave that prefix reusable. Rewriting an identity can invalidate an append
proof even if no viewer has reached it.

[History selection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/projection.rs)
checks the committed completion or inherited installation against the
checkpoint header. The primary and auxiliary readers share this check.
An auxiliary reader can stop before a pending tool batch. Its shorter
prefix must still contain the checkpoint. The reader validates a frozen cut once
for a batch of originals in the same SQLite snapshot. Each original keeps
its own range, identity and content checks. A subsequent transaction and a
caller-supplied cut each need fresh evidence.

The [history regression](../../../tests/scripted/durable/projection_tests.rs)
installs a second checkpoint with 32 original messages. It compares the
selection, frontier and every message on the first read and the next read.
The table gives observed counts with the test applied to
[`e6f205941`](https://github.com/Caismis/rustX/commit/e6f205941dffd86f699240fe88fc98fdf7dbe89c)
and the upper bounds the revised code passed. Each triple counts checkpoint
headers, completion lookups and decoded activation bodies, in that order.

| Reader | First read before | First read limit | Next read before | Next read limit |
| --- | ---: | ---: | ---: | ---: |
| Primary | 136 / 36 / 1 | 3 / 2 / 1 | 5 / 2 / 0 | 1 / 1 / 0 |
| Auxiliary | 139 / 38 / 2 | 3 / 2 / 1 | 8 / 4 / 1 | 1 / 1 / 0 |

The first read also checks the checkpoint's source cut and its successor.
Rewinding the journal or ledger still invalidates a warm selection.

The [fixed turn test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/turn_write_work_tests.rs)
warms eight turns and measures the ninth. Each model request now makes two fewer
queries for the latest activation and reads the conversation record once.
A second transaction still checks its own checkpoint. All changed SQL
counts came from request reads.

| Turn | Statements before and after | VM steps before and after | Fresh prepares | Commits | WAL frames | Event index entries |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Text | 232 to 229 | 11,657 to 11,601 | 37 | 7 | 141 | 31 |
| Tool | 604 to 598 | 26,946 to 26,834 | 71 | 13 | 321 | 63 |

The later [long-context change](long-context.md) reduces these WAL counts to
135 and 289 frames with the same statement, VM step and commit counts.

The [acceptance checks](acceptance.md) cover durable receipts, interrupted
effects and lost acknowledgements. An old approval, a history page or an
old execution handle cannot grant a new dispatch.

## Skill capture and selection

[Roam's prompt loader](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/prompt/loads.ts#L1)
uses directory observations to determine when to read again. In rustX,
capture, watch registration and the published configuration share one
immutable directory map. A bound discovery keeps the original package
list only for callers that compare it with a second observation. The
[paired discovery checks](../../../docs/skill-discovery.md) remain because
a same-length memory-mapped edit can escape notification. The
[preparation experiments](../preparation/README.md) include that case.

The runtime reuses the same Skill snapshot during startup, inspection and
source refresh. It no longer rebuilds packages from a published catalog
or copies every instruction path into the resource generation. The one
list of bindings includes hidden packages. A filtered catalog retains the
index of each selected binding. With `alpha` and `pdf` installed, selecting
only `pdf` previously returned the ID of `alpha` alongside the name `pdf`.
The [regression tests](../../../src/capabilities/coordinator.rs) also place
a hidden package before `pdf`. They check the header, full response, row
and field read. A separate refresh test keeps a child's frozen metadata
and confirms it has no package authority.

## Search

[Roam](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/search/database.ts#L196)
refuses a missing or incompatible index during a running session. rustX
also guards against replacing the file behind an open connection.
A warm writer checks the file before and after use. It no longer repeats
the same file check immediately before work. A new connection still needs
a check after validation, including a late result from a worker. The
[replacement tests](../../../src/local_runtime/search/sync.rs) cover old
writers, stale readers and purge acknowledgements. SQLite's
`quick_check(1)` stays on the worker for foreground catch-up. Schema
metadata alone can miss damage to a postings page.

The [plan comparison](../../../src/local_runtime/search/store/measurement.rs)
runs both joins on the same database. Each must return the same distinct
count, ordered hits and ranks. The count rule still uses 64 postings per
eligible ordinal. The page starts from the postings at six distinct matches.
At five, all four original five-hit controls favored the ordinal join.
At twelve, all four original twelve-hit controls favored the postings.

The [200 cases](simplification/storage/plans.tsv) include those 80 original
controls and 120 smaller result sets. The new cases vary the number of
hits, the number of documents, the distance between matches, the search
expression and the number of fragments per message. Both joins ran on
the same data. Each timing has one warm-up and five samples. The p95 is
the highest observation.

| Rule | Pages taking the slower join | Sum of excess median times | Largest excess |
| --- | ---: | ---: | ---: |
| Start from postings at 16 hits | 58 | 1,194.5 ms | 183.5 ms |
| At 6 hits | 19 | 106.6 ms | 40.3 ms |
| At 5 hits | 25 | 92.9 ms | 19.6 ms |

To reproduce a row, start with the count plan. Switch to FTS for pages
whose hit count reaches the indicated threshold. Subtract the smaller of
the two page medians from the selected median for each case. These sums
weight each fixture equally. They do not predict production latency.

Six changed 63 decisions. It helped 51 and hurt 12. The largest added cost
was 6.967 ms at six hits in 65,536 documents. Five would help fragmented
documents but hurt more queries and cost up to 12.069 ms extra in a
five-hit control. Six preserves the controls with the smaller number of
losses. Five hits in 196,608 postings across fragments still cost 40.3 ms
extra. The unchanged count rule picked the slower join seven times.

## Repeated measurements

These runs compare [the #772 implementation](https://github.com/Caismis/rustX/commit/e6f205941dffd86f699240fe88fc98fdf7dbe89c)
with [the changes above](https://github.com/Caismis/rustX/commit/388d4ab2dc375e61cacd707d90154a97230c1638).
Each pair of times gives p50 and p95 in milliseconds. The tables include
minimum and maximum as well. The storage rows use 15 samples across three
rounds. The previous [storage report](../storage/README.md) defines the
fixtures and the [preparation report](../preparation/README.md) describes
the Workspace and model workloads.

| Operation at 100,000 messages | Before | After |
| --- | ---: | ---: |
| [Text turn](simplification/storage/writes.tsv) | 1,779.8 / 2,486.7 | 1,776.1 / 1,826.4 |
| [Two-request tool turn](simplification/storage/writes.tsv) | 3,882.3 / 4,055.5 | 3,986.1 / 5,506.5 |
| [Warm strict search](simplification/storage/operations.tsv) | 1.004 / 1.038 | 1.002 / 1.029 |
| [Rare recall on a warm reader](simplification/storage/recall.tsv) | 4.135 / 4.288 | 4.169 / 4.294 |
| Rare recall on reopen | 4.774 / 4.945 | 4.716 / 4.823 |

The five-level fork saved [five statements](simplification/storage/sql.tsv)
per request and kept the commit count and sync calls. Frozen input still
occupied 20,203,939 bytes for text and 40,419,701 for tools. The tool
median rose 104 ms and its p95 rose 1,451 ms. Its process CPU p95 fell
from 4,034 to 3,980 ms. There is no consistent turn speedup. Of 153 read
cases, 52 had a higher median. The largest increase was 0.586 ms for the
frequent query at 100,000 messages. The [native tool runs](simplification/storage/envelopes.tsv)
include process and fixture setup.

Each side attempted 405 automatic queries with 135 hits, 270 misses,
zero skips, zero failures and none over 50 ms. The [provider runs](simplification/storage/provider.tsv)
kept three HTTP requests per case and one scope capture. The cue-only
case skipped the lookup. An unavailable index yielded no pointer.
[Initial indexing](simplification/storage/setup.tsv) reached the time
limit in two of nine runs after the change. The two timed-out runs reported zero
entries at 1,000 and 100,000 messages. They took 50.270 and 50.179 ms.
The other seven reached the 256-entry budget, so the median in each
size group is 256. Cancellation and return can finish after the time
limit. Neither result permits a definitive miss before catch-up finishes.

For [two Sessions in one Workspace](simplification/preparation/workspace.tsv)
each cell gives the median elapsed milliseconds before and after the
change. The driver discarded the first round. It measured five rounds
with five unchanged turns apiece. The edit interval ends after both
Sessions see the change and one completes a turn. The other Session
then takes its turn.

| Skills / tools | Attach | First turn | Unchanged | Edit |
| --- | ---: | ---: | ---: | ---: |
| 10 / 50 | 253 to 238 | 296 to 302 | 187 to 189 | 461 to 467 |
| 100 / 200 | 460 to 426 | 411 to 429 | 199 to 200 | 619 to 610 |
| 500 / 1,000 | 1,229 to 1,226 | 952 to 912 | 314 to 312 | 1,477 to 1,462 |

Results varied by size and operation. At 100 Skills the other Session's
turn after a change took 234 ms, up from 211. At 500 Skills, median
server RSS after the edit fell from 337 to 316 MiB. At 10 Skills it rose
from 236 to 240 MiB. The [stress runs](simplification/preparation/stress.tsv)
each cover 54 turns at 100 Skills. The last nine turns with changes had
median server RSS of 292,380 and 288,564 KiB respectively. With fixed
resources the corresponding readings were 258,544 and 260,284 KiB.
These process measurements do not isolate the live Skill allocations.

[Tracing](simplification/preparation/trace.tsv) found one range transfer
per edit at all three sizes on both builds. With 500 Skills each edit ran
290 resource requests and read 119,108 marker bytes locally. Unchanged
and idle phases ran no such requests. The trace found zero live watches at
fixture shutdown, which includes terminating the server. The code shares
metadata within a capture. It still checks the Workspace again when its
contents might have changed.

All 75 [model input cases](simplification/preparation/input.tsv) kept
their token counts, item counts and wire sizes. The 27 [request digests](simplification/preparation/wire.tsv)
matched. Across the input cases, the median ratio of median CPU times
was 1.005. For [catalog preparation](simplification/preparation/catalog.tsv)
it was 0.980 and for [cloning](simplification/preparation/clone.tsv)
1.011. These timings do not support a general speedup.

## Behavior under change

| Action | What the tests checked |
| --- | --- |
| Read a [trajectory](../../../web-console/test/e2e/trajectory-durable-reads.spec.ts) | A prior multibyte tool result is readable during streaming. Earlier system prompts survive restart and an edited retry. [Child details](../../../web-console/test/e2e/subagent-recovery.spec.ts) keep the editor and independent Stop control during read recovery. |
| [Edit the second question](../../../web-console/test/e2e/later-edit-trajectory.spec.ts) and [retry](../../../web-console/test/e2e/response-retry.spec.ts) | The first turn and its version selector survive. Retry removes the superseded reply from the new branch. The [command test](../../../web-console/test/e2e/commands.spec.ts) uses an upload and revisits the original branch. |
| [Continue a fork](../../../web-console/test/e2e/fork-transcript.spec.ts) | The fork inherits its authorized history. A later parent message stays out of [search](../../../src/local_runtime/search/sync_tests.rs). [Lineage tests](../../../src/local_runtime/session/tests/lineage_cuts.rs) check the response boundary, later checkpoints, repeated forks and removal of the source. |
| Open [question and approval details](../../../web-console/test/e2e/question-panel-parity.spec.ts) | The pending draft survives at 390 and 1,440 pixels in both themes. |
| Change a Skill during capture | The [bound Workspace tests](../../../tests/scripted/app_server/configuration/session_creation.rs) reject stale observations and continue watching after a failed read. |

The first full process run found a race in the persisted-model test.
An initial Workspace observation could publish while a model change was
in preparation. The runtime refused the change with
`model_selection_conflict`. Forty ordinary repeats did not hit that
ordering. Delaying publication in a separate build reproduced the
conflict in all three tests that changed a model just after attachment.
The [process fixtures](../../../tests/process/app_server.rs) now wait for
the initial configuration to apply, then submit the change once. With
the same order forced, all three passed. The
[concurrent selection tests](../../../tests/scripted/app_server/model_selection.rs)
still require rejection if another publication wins during a change.
A live caller can still receive that conflict and must reread authority.

## Reproduce both comparisons

Use the same Linux host and toolchain as [#772](../storage/README.md).
The two builds use the locked all-features test profile. Keep both trees
until the last run finishes. Use Bash and a fresh output directory.

```bash
set -euo pipefail
before=e6f205941dffd86f699240fe88fc98fdf7dbe89c
after=388d4ab2dc375e61cacd707d90154a97230c1638
out=$(mktemp -d)
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=1 RUST_TEST_THREADS=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
for side in before after; do
    mkdir "$out/$side"
    git archive "${!side}" | tar -x -C "$out/$side"
    (cd "$out/$side" && PYTHONPATH=test-support python3 benchmarks/runtime/storage/build.py "$out/bin/$side")
done
cd "$out/after"
export PYTHONPATH=$PWD/test-support/fake-provider/src
nice -n 10 taskset -c 0-7 bash benchmarks/runtime/storage/collect.sh "$out/bin" "$out/storage-raw"
python3 benchmarks/runtime/storage/report.py "$out/storage-raw" "$out/storage"
grep -h 'index .*TimedOut' "$out/storage-raw/after/"*-[123].log || true
mkdir "$out/prep"
for side in before after; do
    ln -s "$out/bin/$side/rustx" "$out/prep/$side"
done
nice -n 10 taskset -c 0-7 bash benchmarks/runtime/preparation/collect.sh "$out/prep" "$out/preparation-raw"
python3 benchmarks/runtime/preparation/report.py "$out/preparation-raw" "$out/preparation"
```

The reports regenerated all 15 tables byte for byte from the captured
runs. The storage report also rejected 400 single plan-label changes, four
missing-row cases, one duplicate and the previous threshold's choices.
On a clean build, the conformance harness passed 65 tests with four
ignored. The selected runtime, storage, Skill, search, provider and MCP
groups passed 1,984 with 33 ignored. The timing scripts invoke the
corresponding manual measurements separately.
