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

The [SQLite mutation hook](../../../crates/rustx-durable/src/sqlite/mutations.rs)
reads one layout for each of three tables at installation. The previous
owners made seven layout queries. The same transaction now reads the schema
versions and checks triggers. A conversation update decodes the coordinates
of each row image once. Append validation, history and response pages still
invalidate independently. Changing a response outside a loaded prefix can
leave that prefix reusable. Rewriting an identity can invalidate an append
proof even if no viewer has reached it.

[History selection](../../../crates/rustx-durable/src/sqlite/projection.rs)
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

The [fixed turn test](../../../crates/rustx-durable/src/sqlite/turn_write_work_tests.rs)
warms eight turns and measures the ninth. Each model request now makes two fewer
queries for the latest activation and reads the conversation record once.
A second transaction still checks its own checkpoint. All changed SQL
counts came from request reads.

| Turn | Statements before and after | VM steps before and after | Fresh prepares | Commits | WAL frames | Event index entries |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Text | 232 to 229 | 11,657 to 11,601 | 37 | 7 | 141 | 31 |
| Tool | 604 to 598 | 26,946 to 26,834 | 71 | 13 | 321 | 63 |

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
