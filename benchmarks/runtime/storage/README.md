# Session storage and conversation recall

The comparison covers canonical turns, fixed history cuts and the SQLite
search index. The provider replay separately checks the prompts and the
exact original returned by the tools. All instrumentation lives in test
builds or the collection process.

## Revisions

The baseline is the integrated runtime at
[`c1300710e`](https://github.com/Caismis/rustX/commit/c1300710e42163716c1d0ccf4e155b586d9f2a90).
The before build adds the measurement code and regression fixtures. The
after build includes the product changes. Both use the same trace counters,
corpus and turn sequence. The external replay loads the same provider code
for both builds so that both must pass the stricter storage error checks.

## Results

At 100,000 messages, the baseline text turn spent 7.68 billion of its
7.77 billion SQLite instructions reading the history for one request.
The reader now walks each selected ledger interval in ordinal order.
The same phase ran 1.20 million instructions. The number of commits
and the amount of input saved stayed the same.

The [follow-up measurements](../session-cost/long-context.md) separate
the fifth Fork from its compacted parent and a live Agent Loop. They trace
which references account for the 20.2 MB text input and measure the cost
of rebuilding that input from the saved branch range.

### Turn cost

Each time is the wall median and p95 in milliseconds across 15 samples.
The [turns](results/writes.tsv) include process CPU, byte counts and
synchronization calls. The [per-stage SQL counts](results/sql.tsv) include
the work that SQLite performs inside each statement.

| Messages | Turn | Before, ms | After, ms | SQLite instructions before | After |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,000 | Text | 77.7 / 83.1 | 22.5 / 24.6 | 1,921,850 | 30,727 |
| 1,000 | Tool | 184.1 / 199.3 | 60.2 / 73.2 | 4,230,843 | 77,026 |
| 10,000 | Text | 2,603 / 2,731 | 187 / 213 | 87,755,216 | 138,727 |
| 10,000 | Tool | 5,149 / 5,235 | 424 / 472 | 178,837,047 | 293,026 |
| 100,000 | Text | 192,211 / 192,980 | 1,777 / 1,814 | 7,767,800,820 | 1,218,727 |
| 100,000 | Tool | 386,308 / 387,610 | 3,872 / 5,561 | 15,568,351,549 | 2,453,026 |

Both builds committed seven times for text and thirteen for a tool.
The separate trace counted zero, zero and three `fsync` calls during
the three text workloads in order of size. It counted zero, three and
six during the tool workloads. Neither build called `fdatasync` inside
the measured turns. No acknowledgement moved across a commit.

The [store replay](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/test_support.rs)
calls `load_head` for the revision and `projected_history` for the input.
The first call materializes all active identities on every model step.
At 100,000 messages the text case saved 20,203,939 input bytes. The tool
case saved 40,419,701 across two requests. Both builds hashed the same
number of bytes. The new tool replay ran 62 SQL statements to prepare the
two requests instead of 3,170. They returned 200,140 rows including
metadata, up from 200,122. Two tool turns took over five seconds of
wall time. Both spent at most 4.08 seconds on
CPU. The trace cannot attribute the remaining time.

### History and explicit search

These are wall medians in milliseconds. The [operation table](results/operations.tsv)
also reports tails, spread, process memory and statement counters.

| Messages | Fork scope before / after | Warm strict before / after | Warm continuation before / after |
| ---: | ---: | ---: | ---: |
| 1,000 | 29.78 / 0.181 | 44.92 / 1.010 | 77.48 / 2.44 |
| 10,000 | 288.65 / 0.187 | 841.87 / 1.100 | 1,752.73 / 13.28 |
| 100,000 | 2,896.51 / 0.202 | 4,393.56 / 1.017 | 41,474.69 / 157.36 |

The six-segment fork now needs 30 result rows and 1,871 instructions
for a warm scope at every size. Reopening at 100,000 messages took
3.58 ms for a scope and 2.90 ms for items, including connection setup.
Strict search on that corpus took 1.52 ms after reopening and 1.01 ms
with a writer. Median RSS during warm strict search rose from 362,028
to 368,188 KiB. The measurement includes the whole process. It cannot
isolate retained cache memory.

The rare query uses more small statements, fourteen instead of six.
It avoids scanning most postings. Exact counts and BM25 ranking of
common terms still grow with the number of candidates. The continuation
at 100,000 messages ran 2,646,521 instructions. An explicit page can
take longer than the automatic recall budget.

Three of 153 operation medians increased. All three read the empty
retired tail before compaction, with no SQL. The largest change was
0.436 to 0.493 microseconds. In the separate [native tool tests](results/envelopes.tsv),
item and range medians rose by 2.39 and 1.22 ms. Their distributions
overlap and include process startup. These tests support conclusions
about the output contract, with little evidence of a timing change.

### Automatic recall and index startup

Both builds made [405 prechecks](results/recall.tsv) after backfill.
Each found all 135 expected pointers, returned none for the 270 negatives
and recorded zero skips, failed lookups or calls over 50 ms. With 100,000
messages the new rare-query median and p95 were 4.17 and 4.49 ms warm,
4.74 and 4.84 ms after reopening, and 4.15 and 4.20 ms with a writer.

The [first catch-up and backfill](results/setup.tsv) run separately.
All nine baseline starts and eight new starts reached the 256-entry
limit. One new 10,000-message start timed out at 50.48 ms and reported
zero scanned entries. All incomplete indexes suppressed pointers.
At 100,000 messages the remaining backfill after the first 256 entries
took 7.36 seconds before and 7.41 seconds after at the median. The timer
excludes the sibling branch. All six separate synchronization runs hit
the startup timeout. The longest took 69.41 ms on the baseline and
50.25 ms on the new build. These instrumented runs are excluded from
the timing table.

The [provider replay](results/provider.tsv) made three HTTP requests
per case, including the untimed summary. Automatic recall captured the
scope once. The search and read tools each checked their own scope.
Request preparation read the projected history five times, down from six.
Successful pointers added 129 estimated tokens. The other two cases
added none. With pointers, median wall time fell from 461 to 436 ms
while p95 rose from 492 to 526 ms. With the index unavailable the
median rose from 406 to 414 ms. The ranges overlap in all three cases.
This small replay does not establish an end-to-end speedup.

### Search plan limits

The [80 plan comparisons](results/plans.tsv) check both possible joins.
This build uses a threshold of 64 postings per eligible ordinal for the count.
A dense posting list favors an ordinal range. A sparse list favors
starting at the matching row IDs. A time filter grows its probes by a
factor of eight to avoid repeatedly counting the same wide window. A
prefix first checks for eligible documents before expanding a global
vocabulary.

The page uses the exact match count. At 16 or more matches it starts
from FTS to avoid repeating BM25 work. The planner picked the faster
median in 75 of 80 counts and 76 of 80 pages. All four slower pages
had 12 matches. The largest difference was 13.29 ms at 102,048 postings.
The largest count difference was 5.45 ms at 2,048 visible messages
and 102,048 postings. Probing itself took up to 4.61 ms at the median.
These thresholds depend on document density and query shape.
The [follow-up comparison](../session-cost/simplification.md) adds 120 cases
with smaller result sets and describes the revised page threshold.

## What a turn commits

| Operation | Owner and acknowledgement |
| --- | --- |
| Accept input and adopt the pending batch | The inbox receipt identifies accepted work. The adoption transaction publishes the canonical user message and the batch decision together. A retry uses the committed sequence. |
| Start an attempt and freeze each model request | The event journal orders the attempt. The request document binds selected input bytes, snapshot metadata and their digests. The commit precedes submission to the provider. |
| Publish assistant output and run a tool | The call and its occurrence identify the invocation. Its completion event owns the result. The canonical tool record references the result by position and digest. The next frozen input includes the verified result. |
| Finish a turn | The settlement transaction publishes the final canonical output and its required terminal evidence. Waiters resume only after the required commit. The storage replay times the individual store APIs. The external provider and process-death cases exercise the composed path. |
| Publish a compaction | Prepared checkpoint bytes alone cannot select a new projection. The committed activation and receipt select it. A killed process reopens on one side of this boundary. |
| Index and query | The index worker can rebuild from canonical rows. An index transaction advances the cursor, documents and revision together. A read-only precheck never schedules or waits for backfill. Plans, verified membership and request-only pointers are disposable. |

## Reproduce

Use Linux, the locked toolchain, the repository's fake provider setup, a C
compiler and `strace`. Run from the repository root. Use the report revision
that matches the 80 search cases in this run. Build in two clean source trees
and preserve the binaries before timing. The native executables keep their
original paths to the provider project. Keep both extracted source trees
until the comparison finishes.

```bash
set -euo pipefail
before=c5c9237f6ce35fefff2f451f248acd438696b58e
after=e6f205941dffd86f699240fe88fc98fdf7dbe89c
out=$(mktemp -d)
git archive 50d92b4dc benchmarks/runtime/storage | tar -x -C "$out"
scripts=$out/benchmarks/runtime/storage
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=1 RUST_TEST_THREADS=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
for side in before after; do
    mkdir "$out/$side"
    git archive "${!side}" | tar -x -C "$out/$side"
    (cd "$out/$side" && PYTHONPATH=test-support python3 "$scripts/build.py" "$out/bin/$side")
done
export PYTHONPATH=$PWD/test-support/fake-provider/src
nice -n 10 taskset -c 0-7 bash "$scripts/collect.sh" "$out/bin" "$out/raw"
python3 "$scripts/report.py" "$out/raw" "$out/tables"
```

Each side uses the locked all-features test profile. Both test executables
keep their matching native programs beside them. Use one test thread and
serialize the two builds and all timed processes. Each round runs one warm-up
and five samples per case. The baseline runs first in rounds one and three.
The modified build runs first in round two. Collect synchronization calls
outside the timed runs.

The local host was an Intel Core i9-14900K with 32 logical CPUs on Linux
7.0.0-43-generic x86_64, Rust and Cargo 1.100.0, SQLite
3.53.2, GCC 13.3.0 and Python 3.12.3.

## Workloads and limits

- The deterministic corpus uses batches of 512 messages, one rare English
  identifier and Chinese phrase, an active duplicate, a repeated error every
  thirteenth row, common prose and a 96,000-byte UTF-8 body. Compaction keeps
  an early Original and the last eight messages. Five forks each add a local
  row. Every parent gains later text. A sibling repeats the rare identifier.
  The expected retired hit is `history-000041`. The active copy and sibling
  must never substitute for it.
- Every history and search operation has a reference call, five timed calls
  and one separately counted call. All results must match the reference,
  including the IDs, order and continuation. The fixture asserts the clipped
  branch, checks the retired tail and disjoint ranked pages, and verifies the
  rare hit in both strict and relaxed search. The direct frequency and
  candidate probes isolate lookup work without a deadline. Automatic recall
  always uses its 50 ms lookup budget.
- `plain` and `compacted` use the root. `fork` and `warm` reuse the open leaf
  and index respectively. `reopen` opens a fresh connection for each sample.
  The OS page cache stays warm. `writer` holds another connection in
  `BEGIN IMMEDIATE` on the same WAL database during reads. This measures
  overlap with a reserved writer. It does not simulate saturating disk I/O.
- First-page catch-up uses the ordinary 256-entry, 2 MiB, 50 ms limits.
  An incomplete index cannot supply a pointer. A separate setup loop then
  indexes the corpus and sibling for steady-state queries. Its larger
  batches are excluded from recall timings. The setup table distinguishes
  exhausted entry budgets, timeouts and wall time over 50 ms.
- Text and tool loops each use one warm-up, five timed turns and a separate
  instrumented turn. The tool case freezes two requests. The SQL table
  reports statement executions, prepares, returned rows and SQLite VM
  instructions per phase. Rows count results of the traced statements,
  including identity and metadata reads. FTS5's internal queries are excluded.
  Each execution subtracts SQLite's cumulative 32-bit step counter with
  wrapping arithmetic before adding the delta to the 64-bit total. This
  handles a cached statement that crosses the signed boundary. VM
  instructions expose scans hidden behind aggregates. Neither metric counts
  physical page reads. `entries` counts new authority and observation rows.
  `record_bytes` excludes generated columns. `document_bytes` includes the
  request envelopes. `digest_input_bytes` counts selected JSON bytes and the
  bytes fed to the metadata digest, including its domain, length and input
  digest. It excludes unrelated content hashes and temporary copies.
- `sync.c` timestamps libc `fsync` and `fdatasync` calls on a separate
  run. A 1K control compares descriptors, operation, success and timestamps
  with `strace`. The trace must span both instrumented turns. A turn can
  contain zero calls even though setup and teardown sync the files. The
  report counts only calls inside each turn. The crash tests kill a
  process. They do not simulate power loss.
- `envelopes.py` runs six unchanged native-tool tests in separate processes.
  Each includes fixture setup, tool execution, response serialization and
  validation. The UTF-8 test follows every offset, reconstructs the original
  and opens its artifact. Ranked continuation checks every returned hit.
  Process CPU includes test setup and assertions.
- The after build runs a separate in-memory comparison of the two ranked
  joins. The first session has 2,048 matching documents. A second session
  supplies up to 100,000 more. Each visible prefix has one assistant
  message. For each prefix, the test measures all roles and the assistant
  role alone. It checks that the two joins give the same count and the
  same ordered first page of up to 20 hits, including scores and excerpts.
  The `ordinal` plan looks up documents by segment and ordinal. The `fts`
  plan starts from matching FTS row IDs. The table separates plan selection,
  counting and fetching. Each cell uses one warm-up and five samples.
  The p95 is therefore the maximum.
- The external replay uses the real catalog, adapter, HTTP client and stream
  parser. It compacts the same history before timing submission through
  settlement. All cases verify the original via `conversation_search` and
  `conversation_read` as applicable. A successful pointer appears only in
  request feedback. The cue-only and unavailable-index cases finish without
  it. HTTP counts include the untimed summary request.

Durations in the tables are `p50/p95/min/max`. The median averages the two
central values for even samples. The p95 uses nearest rank. CPU is process
CPU. RSS and peak RSS are Linux process measurements and include fixture
construction, retained SQLite pages and allocator high-water effects.

## Recall under concurrent writes

The separate [coding replay](../../../src/context/recall_tests.rs) found the
expected original in all six positive cases on each build. Neither build
produced a pointer for any of the six negatives. Nine inputs queried the
index. Successful pointers averaged 134.3 estimated tokens, with a maximum
of 162 against the 400-token budget. The disabled control attaches zero
pointers by construction.

| Condition | Samples per build | Before, ms | After, ms |
| --- | ---: | ---: | ---: |
| Fresh index handle | 25 | 1.546/2.372/1.331/2.404 | 1.387/2.154/1.192/2.210 |
| Reused handle | 100 | 1.054/1.898/0.844/2.222 | 0.913/1.705/0.711/1.726 |
| Two background writers and one reader | 100 | 3.212/7.672/1.082/9.559 | 3.159/6.860/1.115/7.664 |

Each series ran once. The latter two warm up for ten calls. This test
reports p50/p95/min/max using zero-based indices `floor(n * p)` for the
percentiles. Reopening a handle leaves the filesystem cache intact.
Neither side had an unexpected result or a failed lookup in these 225
calls. The background workers completed 41 write iterations and 103 reads
before, 45 and 115 after. The amount of concurrent work varies, so the
timing differences here are inconclusive.

```bash
for side in before after; do
    nice -n 15 taskset -c 10-11 "$out/bin/$side/rustx/tests" \
        --test-threads=1 --nocapture strategy_b_coding_replay_evaluation_and_latency_benchmark
done
```

## Locked and changing indexes

A cold explicit search and an explicit read after a precheck each waited just
over five seconds for an exclusive lock. The first case used the WAL index.
The second put a test copy in rollback journal mode so that a writer could
lock out an already open reader. Read-only connections now allow 50 ms per
lock conflict. A shorter lookup budget reduces the wait. The interrupt guard
restores the reader or writer's own timeout before the next operation.

Schema validation reads the file header, table and trigger names, format,
tokenizer and revision in one transaction. In the regression test, a writer
repairs the format tag and invalidates the user version in one WAL commit.
Taking the old header and the new tag could make two incompatible versions
look valid. The first check now rejects the format and the next rejects the
user version. In a separate probe of the bundled SQLite library, a writer
tried to take a 20 ms exclusive lock before each of seven schema queries.
It acquired seven locks with independent queries and only one with a
shared snapshot.

The precheck gives SQLite the time left at the start of the operation.
It checks the deadline during execution and before accepting the result.
Preparing and stepping even one statement can each need a lock.
In an isolated rollback-journal probe, a 21 ms busy timeout allowed 37 ms
across those two waits. A single virtual instruction, an OS file operation
or scheduler delay can also run past the deadline. Explicit ranking can
take longer than 50 ms.

The separate locked-index case holds the transaction through settlement.
Three runs before the lock fix took 5.48 to 5.51 seconds per turn. Four
after the fix took 0.52 to 0.57 seconds. Each sent three provider requests,
including the summary. The provider requires a database lock error and a
successful canonical read. A JavaScript error from accessing an empty hit list fails the test.
The unavailable-directory case checks the storage error independently.
Both use the validated references in the summary. Neither needs a retry
or another model request.

## Local checks

| Area | Evidence |
| --- | --- |
| [Durable storage](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite) | 692 tests passed. The separate fork timing test passed at 100, 200 and 400 turns. It compares the same page at the root and in a fork. |
| [Crash boundaries](../../../tests/boundary/durable/process_death) | 88 cases passed. The child entry runs under its parent. Killing the process on either side of checkpoint publication left a consistent receipt, active projection and timeline. |
| Agent execution, search, recall and conversation tools | 235 tests passed. The two manual measurements run under `collect.sh`. The cancellation test interrupts a running SQLite statement and then queries the same connection successfully. |
| [Composed conformance](../../../tests/conformance) | 65 tests passed. The runner skips a child entry and three manual timing tests. All five recall scenarios ran against the external provider. |
| Contracts and supporting processes | 36 contracts, 88 supervisor tests and 63 Python provider tests passed. |
| Lifecycle models | Paired TLA+ and Lean checks passed with 9 Agent Loop and 143 durable Rust witnesses. Agent Loop explored 2,708 distinct states, final settlement 165 and Code Mode replay 646. |
| Build checks | Workspace format, all-feature Clippy with warnings denied, production dependencies and the capacity ledger passed. |

One development run of the Code Mode scope case missed the expected
pointer. The log did not identify the reason. The same binary passed all
12 immediate repeats and three more starts with the executable pages
evicted from a private copy. The full conformance run on the measured
source passed with the original 50 ms budget and the same assertions.

Run the tests from the checkout root with the same environment as the
build above. The final two commands use the repository's documented
TLA+ and Lean toolchain.

```bash
cargo test --locked --all-features -p rustx-durable --lib
cargo test --locked --all-features -p rustx-durable --lib -- \
    --ignored --nocapture --test-threads=1 tree_fork_turn_pages_stay_close_to_root_cost
python3 test-support/prepare_native_tests.py -- cargo test \
    --locked --all-features -p rustx-process-supervisor --lib --bins --no-run
cargo test --locked --all-features -p rustx-process-supervisor --lib --bins
cargo test --locked --all-features -p rustx --test contracts
(cd test-support/fake-provider && uv run --frozen pytest)
"$out/bin/after/rustx/tests" --test-threads=1 boundary_suites::durable::process_death::
"$out/bin/after/rustx/tests" --test-threads=1 local_runtime::search:: \
    context::recall agent::execution:: tools::native::conversation_
"$out/bin/after/conformance/tests" --test-threads=1
python3 test-support/verify_lifecycles.py AgentLoop
python3 .agents/skills/verify-rustx-durable/model/check_models.py
```
