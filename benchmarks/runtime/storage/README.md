# Session storage and conversation recall

The comparison covers canonical turns, fixed history cuts and the SQLite
search index. The provider replay separately checks the prompts and the
exact original returned by the tools. All instrumentation lives in test
builds or the collection process.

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
compiler and `strace`. Build in two clean source trees and preserve the
binaries before timing. Run the following from the checkout containing these
scripts. Set `before` and `after` to the measurement revisions in the results.

```bash
set -euo pipefail
scripts=$PWD/benchmarks/runtime/storage
out=$(mktemp -d)
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export RUST_TEST_THREADS=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
for side in before after; do
    mkdir "$out/$side"
    git archive "${!side}" | tar -x -C "$out/$side"
    (cd "$out/$side" && PYTHONPATH=test-support python3 "$scripts/build.py" "$out/bin/$side")
done
nice -n 10 taskset -c 0-7 bash "$scripts/collect.sh" "$out/bin" "$out/raw"
python3 "$scripts/report.py" "$out/raw" "$out/tables"
```

Each side uses the locked all-features test profile. Both test executables
keep their matching native programs beside them. Run the fake provider from
the checkout root. Use one test thread and serialize the two builds and all
timed processes. The local host was an Intel Core i9-14900K with 32 logical
CPUs on Linux 7.0.0-43-generic x86_64, Rust and Cargo 1.100.0, SQLite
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
