# Warm Pi SQLite work

Use Linux, Python with assertions enabled, Node 26.15.1 and the clean, built
Pi checkout specified in [README](README.md). Set PI to the checkout and OUT
to a fresh output directory. From the rustX root run

```sh
python3 benchmarks/runtime/pi-comparison/pi-work.py --pi "$PI" --out "$OUT" --runs 10
```

Each sample uses a fresh Node process and database. Four settled questions
with local scripted replies warm the harness and leave nine entries. After
a WAL truncate, the meter covers the fifth submission through completion
and idle. Entry inspection, control queries and closing are outside the
interval. Durable submits directly to the conversation. Roam goes through
the worker harness with a sender and request ID, including one lookup
for duplicate submissions. Both use the Pi fake provider in process.

Text and empty-result probe match the question history and tool behavior
in native.rs. The read case instead uses Pi's read tool on the note from
oracle.py. The benchmark checks Linux file access, the second model request
and persisted tool content. Only the selected tool is registered (probe
for text). This isolates local storage work from the HTTP benchmark's
transport, broader Durable tool catalog and growing conversation. It does
not measure latency, crash recovery or physical disk traffic.

## Observations at Pi d5c6ac0

All ten samples per cell gave the same counts. The model saw ten messages
on its first request and twelve on the extra request after either tool.
Final histories contained eleven or thirteen entries respectively.

| Harness | Turn | SELECT | DML | Commits | All SQL | Changed rows | WAL frames | WAL bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Durable | text | 10 | 20 | 4 | 38 | 22 | 48 | 197792 |
| Roam | text | 12 | 25 | 4 | 45 | 25 | 48 | 197792 |
| Durable | probe | 29 | 52 | 12 | 105 | 54 | 120 | 494432 |
| Roam | probe | 28 | 61 | 12 | 113 | 61 | 122 | 502672 |
| Durable | read | 29 | 52 | 12 | 105 | 54 | 123 | 506792 |
| Roam | read | 28 | 61 | 12 | 113 | 61 | 123 | 506792 |

All SQL includes BEGIN IMMEDIATE and COMMIT per transaction. The meter
counts calls to cached statements even when new prepares are zero, as in
all six cases. Durable used 12 distinct SQL templates and Roam used 13.
The meter checks affected rows against SQLite total_changes and checks
transaction calls against both SQL boundaries and WAL commit frames.
Each 4096-byte page has 24 bytes of frame overhead plus one 32-byte header
per WAL. VM steps cover prepared statements only. Exclude raw transaction
controls from any VM step comparison with native.rs.

## Attribution

Cells give SELECT/DML executions. Both tool cases have identical SQL
counts. Roam's durable tables omit the pi.harness.durable prefix here.

| Harness | Table | Text | Tool | Work |
| --- | --- | ---: | ---: | --- |
| Durable | durable_metadata | 4/4 | 12/12 | Load and advance sequence and ID allocation |
| Durable | record_ids | 4/4 | 12/12 | Batch ID checks and registration, including empty batches |
| Durable | documents | 2/0 | 5/0 | Load current documents |
| Durable | document_revisions | 0/4 | 0/10 | Delete and replace revisions in batches |
| Durable | entries | 0/2 | 0/4 | Append conversation items |
| Durable | tasks | 0/4 | 0/12 | Persist task states in batches |
| Durable | submissions | 0/2 | 0/2 | Record submission and settlement |
| Roam | chord_meta | 0/4 | 0/12 | Advance sequence and ID allocation |
| Roam | record_ids | 8/4 | 20/8 | Check and register individual IDs |
| Roam | chord_documents | 3/3 | 7/7 | Read and conditionally update document versions |
| Roam | chord_revisions | 0/6 | 0/14 | Insert and prune revisions |
| Roam | entries | 0/2 | 0/4 | Append conversation items |
| Roam | tasks | 0/4 | 0/14 | Persist individual task states |
| Roam | submissions | 1/2 | 1/2 | Check request ID, record submission and settlement |

The per-sample JSON contains ordered SQL events and WAL commit positions.
summary.json counts SQL templates and groups task writes by transaction. Text commits
generation pending/prepare, running/prepare, running/request and terminal.
A tool adds eight commits. Two transactions each write two task states,
first when a waiting generation schedules the tool and again when its
successor is created as the first generation finishes. This accounts for
14 task writes over 12 commits and the two extra Roam task statements.
Inspect Pi's packages/durable/src/storage/{sqlite,store}/commit.ts and
packages/chord/src/sqlite/node.ts alongside the measured SQL templates.

## Compare each transaction

From the rustX root use the native.py measure output as LOGS and the
pi-work.py output above as OUT. Choose a new directory for REPORT.

```sh
python3 benchmarks/runtime/pi-comparison/costs.py --logs "$LOGS" --pi "$OUT" --out "$REPORT"
```

The candidate SQL pass records outer statements at SQLite statement start,
including the writer thread. Each ORDER line carries its VM steps and SQL
template. The script checks counts and steps against the SQL aggregates.
The clock pass and #782 do not collect ORDER lines.

For text and the empty probe, totals.csv reports one row per run.
families.csv groups those costs by Pi family and product feature.
transactions.csv uses one-based event ranges from BEGIN through COMMIT or
ROLLBACK. Each outside statement gets its own row. The tasks column comes
from Pi bindings. statements.csv links every event to a feature, nearest
Pi storage family (a dash means none) and what dropping that responsibility
would break. Rust templates omit bindings and can serve several callers.
The mapping describes responsibilities, not proof that a separate query
or transaction is necessary. A read counts one outer SELECT or read-only
WITH. DML counts statements including zero-row updates. Changed rows, WAL
frames and bytes cover the whole turn. Pi omits VM steps for transaction
control. The two runtimes use different SQLite builds.

The report's costs.json retains only observed Rust templates. An unknown
template stops the report and leaves three blank fields. Fill in feature,
Pi family and consequence, then rerun with `--catalog "$REPORT/costs.json"`
and a new output directory. Review the resulting costs.json before copying
it beside costs.py.

## WAL page attribution

Add `--pages` to `pi-work.py` or `native.py measure` with both native
fixtures rebuilt. Python SQLite must support dbstat. Each SQL sample
writes a sibling `*.pages.json`. The worker copies the checkpointed
database before counting and saves the WAL after counting. Clock passes
skip both copies. The analyzer applies each commit to a disposable copy,
then opens it read-only to inspect b-tree ownership, including overflow.
Run `python3 -m unittest test_wal_pages` here to check reuse and byte totals.

Each frame contributes the database page size plus 24 bytes. Add the
32-byte file header once. Compare bytes when page sizes differ. These
are logical WAL bytes, excluding checkpoint writes and filesystem costs.
Each frame gets its page's owner at the end of that commit. Retained
pages have the same owner as before. Allocated pages have no previously
observed owner. Reused pages changed owner or returned after a gap.
Unknown includes free and pointer-map pages. A page reused within a
single transaction can only be attributed to its last committed owner.
