# Bash output measurements

The workload ran at [80f1f2c65](https://github.com/Caismis/rustX/commit/80f1f2c6592deb4a7d297a231a41af30fff8e9f8)
and [bc9805f54](https://github.com/Caismis/rustX/commit/bc9805f54894d8566f2cc80b59e578e9ffd529bf)
on one Intel Core i9-14900K host with 125 GiB of RAM,
Linux 7.0.0-43-generic, Rust 1.100.0 and strace 6.8. Each timed run has a fresh
Conversation and runs one command through the Agent Loop, an HTTP fixture,
Execution Server, Execution Client and supervisor. The command emits exactly
N copies of ASCII x in a single line. The test checks exit status and preview
truncation, then reads and checks every promised byte. The wire test below
checks the number of omitted bytes separately.

## Completion and process cost

Each size has one warm-up and five measured runs per revision. Each pair
ran serially on CPUs 0–7. The first revision alternated by size and sample.
Times end when the Agent Loop returns the command result. The upper end
of each range is nearest-rank p95
with five observations. CPU and maximum RSS are medians from Linux `wait4`
for the whole test, including setup, provider and verification. RSS reports the
largest process high-water mark. The test maps a large executable.
This includes resident code and excludes the sum of process peaks.

| Output | Before p50 ms | Before min to p95 | After p50 ms | After min to p95 | Before CPU ms | Before RSS MiB | After CPU ms | After RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 199.0 | 198.0 to 201.8 | 185.3 | 184.0 to 190.3 | 234 | 229.6 | 204 | 245.8 |
| 1 KiB | 200.0 | 197.4 to 203.5 | 188.3 | 186.0 to 193.6 | 235 | 229.5 | 208 | 245.7 |
| 10 KiB | 211.8 | 207.9 to 218.1 | 197.8 | 194.5 to 208.5 | 244 | 228.9 | 239 | 246.3 |
| 16 KiB − 1 | 214.2 | 211.6 to 218.1 | 200.1 | 196.9 to 209.6 | 249 | 229.2 | 239 | 246.5 |
| 16 KiB | 213.8 | 209.6 to 231.6 | 201.5 | 199.9 to 205.1 | 250 | 230.5 | 245 | 245.9 |
| 16 KiB + 1 | 217.1 | 214.6 to 219.3 | 214.1 | 211.2 to 215.7 | 253 | 230.1 | 246 | 246.8 |
| 50 KiB | 219.1 | 217.4 to 221.7 | 216.3 | 210.2 to 229.3 | 256 | 229.9 | 258 | 248.2 |
| 1 MiB | 297.3 | 289.1 to 307.1 | 280.9 | 277.8 to 286.3 | 379 | 230.3 | 359 | 247.5 |
| 10 MiB | 1,244.8 | 1,082.8 to 1,328.3 | 972.0 | 949.5 to 1,178.4 | 1,296 | 231.6 | 1,173 | 246.8 |
| 100 MiB | 9,198.0 | 9,039.7 to 9,327.5 | 8,089.5 | 7,795.8 to 11,474.0 | 11,120 | 230.8 | 9,838 | 247.4 |

All 100 measured commands completed. The 1 KiB result used nine fewer
syncs and no Session artifact. At 100 MiB the range count fell from 1,600
to 200 and median CPU fell by 1,282 ms. The slowest new run took 11.47 s,
longer than any of the five baseline samples. These small samples do not
establish an improvement in tail latency.

Median peak RSS increased by about 16 MiB even at zero bytes. The change
from zero to 100 MiB within the new build was 1.6 MiB. This test cannot
separate the cost of resident executable pages from allocator use.
The installed Server and Client measurements below use separate processes.

An [earlier baseline run](before-initial.jsonl) and a
[superseded prototype](after-initial.jsonl) gave 9,170 and 7,672 ms at
100 MiB. The prototype had an 11,041 ms sample while a separate wire check
ran on other CPUs. It also missed a storage fault at rename. Both runs
remain separate from the final comparison.

## What the provider receives

A separate check runs a real App Server, catalog, HTTP adapter and SSE
decoder with `test-support/fake-provider`. Each revision completes seven
commands in one Session, with two model requests per command. The
[baseline](before-wire.jsonl) and [new run](after-wire.jsonl) agree on
exit status, continuation, preview length and the complete short text.
The commands produce 0 B, 1 KiB, 16 KiB, 16 KiB + 1 B, 50 KiB, 1 MiB and
100 MiB.

The checker also counts the original bytes missing from each preview.
On the baseline all four overflows fail this check. For example, at 16,385
bytes the message says one byte was omitted. Its own marker takes another
27 bytes. The new version includes the marker and character boundaries
when reporting the count. All seven cases pass. The provider-visible
content includes the measured wall time and an operation-specific locator,
so its total size can vary slightly across runs.

A [separate run](after-escaped.jsonl) repeats the boundary with 16,384 and
16,385 NUL bytes. Each byte needs six bytes in JSON. Previously the 64 KiB
model result could end inside an escape sequence. The Client now caps the
encoded string at 48 KiB to leave space for the rest of the result. Both
8,191-byte previews decode, report exactly 8,223 and 8,224 omitted bytes
respectively and lead to the complete original files. Control-heavy output
can therefore spill below 16 KiB of decoded text.

## First publication

The separate traced invocation counts successful opens, creates and syncs for
Client output files and the Session artifact tree through the result marker.
Artifact files exclude the Client log. The request count includes polling and
control activity in the data session. Reply bytes count framed JSON including
base64. [Before](before.jsonl) and [after](after.jsonl) include the file read
and write counts in bytes and the separate request and response totals.
Each pair gives the baseline first.

| Output | Artifact files | Opens | Creates | Syncs | Session requests | Ranges | Range reply bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 4 → 0 | 22 → 5 | 5 → 1 | 9 → 0 | 10 → 8 | 0 → 0 | 0 → 0 |
| 1 KiB | 4 → 0 | 24 → 5 | 5 → 1 | 10 → 1 | 11 → 8 | 1 → 0 | 1,596 → 0 |
| 10 KiB | 4 → 0 | 24 → 5 | 5 → 1 | 10 → 1 | 11 → 8 | 1 → 0 | 13,885 → 0 |
| 16 KiB − 1 | 4 → 0 | 24 → 5 | 5 → 1 | 10 → 1 | 11 → 8 | 1 → 0 | 22,073 → 0 |
| 16 KiB | 4 → 0 | 24 → 5 | 5 → 1 | 10 → 1 | 11 → 8 | 1 → 0 | 22,077 → 0 |
| 16 KiB + 1 | 4 → 4 | 24 → 20 | 5 → 5 | 10 → 10 | 11 → 11 | 1 → 1 | 22,077 → 22,077 |
| 50 KiB | 4 → 4 | 24 → 20 | 5 → 5 | 10 → 10 | 11 → 11 | 1 → 1 | 68,497 → 68,497 |
| 1 MiB | 4 → 4 | 54 → 22 | 5 → 5 | 10 → 10 | 27 → 13 | 16 → 2 | 1,401,973 → 1,398,575 |
| 10 MiB | 4 → 4 | 342 → 58 | 5 → 5 | 10 → 10 | 172 → 34 | 160 → 20 | 14,020,291 → 13,985,887 |
| 100 MiB | 4 → 4 | 3,222 → 418 | 5 → 5 | 10 → 10 | 1,624 → 229 | 1,600 → 200 | 140,207,799 → 139,859,565 |

The ordinary foreground preview remains 16 KiB. A private command that could become a
Job reserves a live log before launch. This accounts for one Client create
and a sync on nonempty output even when no Session file survives. A purely
foreground, nonpromotable capture allocates its log on overflow. The first
overflow, an accepted Job or a partial result requires a continuation.
A script can expand its private preview up to 1 MiB. Binary Workflow stdout
uses its own contract. A text read page keeps the independent 50 KiB and
2,000-line limits.

### Reads, integrity and identity

For N bytes of settled text with a continuation, the Client writes N and
reads N for the transfer. The Server writes N and reads the stored file
twice on both revisions. Digest input counts follow each full traversal in the [writer](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/artifacts/seal.rs),
[Client](../../../crates/execution-client/src/bash_capture.rs) and
[publication path](../../../src/tools/capture.rs).

| Payload hashed | Before | After |
| --- | ---: | ---: |
| Client append | N | N |
| Incoming Server pages | N | 0 |
| Native seal over stored 64 KiB chunks | N | N |
| Whole-file digest during sealing | 0 | N |
| Post-seal chunk verification | N | N |
| Whole-file digest after sealing | N | 0 |
| Total at 100 MiB | 500 MiB | 400 MiB |

The writer checks the source digest during the first stored read.
It seals the length and ordered native chunk hashes. The second read
verifies those hashes against that version after installation and the
durability barriers. A single-pass prototype let the publisher return
success after four stored bytes changed before the seal header write.
Recovery detected the corruption too late.

A subsequent version verified the file before rename. Changing those four
bytes during rename still let the publisher return success. Damaging a
receipt's `complete` field in the same interval also prevented a valid
publisher from installing its own candidate. The final design holds the
receipt exclusively through rename, directory sync and verification of
both the installed bytes and payload. Readers of that locator take the
shared lock. A publisher removes a failed candidate while it still owns
that file. Competing publishers reopen the winner or install their own
candidate if the earlier one was withdrawn. No store-wide lock or third
payload pass is needed.

A short inline result checks the Client digest against the preview once on
the Server. The manifest hashes the domain, length, chunk count and one
32-byte digest per chunk. The native file format is unchanged. The remaining
syncs persist the Client log, reservation, owner, stored bytes, chunk
evidence, sealed header, receipt and affected directory entries.

The Client requests eight random bytes per private directory candidate.
Each filename candidate adds an attempt byte to the SHA-256 state for the
directory and serialized operation key, with at most 16 attempts. The
Server hashes the owner and locator once per receipt lookup or install.
One fixed-size binding plus the artifact ID joins this name to the native
version, length, digest and extent. A temporary receipt uses one exclusive
temporary name in the normal case. No per-page key or receipt is issued.
These are source-level counts for capture ownership. The measurement excludes
unrelated account authentication and random-number generator internals.

### Reuse and failure

The baseline accepted a matching receipt and header without reading the
payload. The new `reuse` counters cover the interval after publication up
to the separate verification marker. Reuse reads and verifies N stored
bytes, with no range request, new artifact, sync or rewrite. A same-length
corruption can therefore make a retry fail even if the receipt still matches.
A partial capture retains its extent. Existing unbound receipts fail closed.

The tests cover loss of the settlement reply, conflicting concurrent
publishers, wrong owner and locator, incomplete digest evidence, partial
writes with a storage-full error, rollback failure, connection loss,
cancellation, restart and fork after deletion. The losing publisher releases
its sealed payload and keeps the ordinal reserved. An interrupted writer
without a seal remains unreadable. Session deletion owns its cleanup.

## MCP and Code Mode

The same library test binaries ran the following isolated tests on CPUs 10 and
11. Each row includes process startup. GNU time reports elapsed seconds to
two decimal places. The [before](before-projection.jsonl) and
[after](after-projection.jsonl) samples include one warm-up and five runs
with user and system CPU. RSS is the median process peak.

| Result | Before p50 ms | Before min to p95 | Before RSS MiB | After p50 ms | After min to p95 | After RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| MCP, 400 text blocks | 750 | 740 to 760 | 119.2 | 760 | 750 to 790 | 120.1 |
| MCP, redacted spill | 110 | 110 to 110 | 185.4 | 110 | 110 to 120 | 190.6 |
| Code Mode, timeout | 110 | 100 to 110 | 180.0 | 100 | 90 to 110 | 185.8 |

The first test assembles 400 blocks of 64 KiB plus an index. The second
checks the full redacted result on the Client. The Code Mode test retrieves
the whole transcript after a timeout, including 20,000 multibyte characters
and a console line.
The timing ranges overlap for all three cases. No speed change is clear.
Median peak RSS rose by 0.9 to 5.8 MiB.

The separate managed Python test starts FastMCP, verifies the multibyte
preview and reads the original serialized envelope from the Client. Its
environment preparation and process startup depend on the local package
cache, so this comparison reports correctness only.

## Backpressure and cancellation

The [installed-product run](installed.jsonl) delays each sealed text reply by
10 ms for 100 MiB plus a 28-byte marker after 2 MiB. Read retrieves the
marker at line 8,193 after publication. The preview omits that line.
The Server received 201 pages. Its largest framed reply was
699,300 bytes. Peak Server RSS was 212,160 KiB and Client RSS was 35,932 KiB.
The 4 MiB control used nine pages and peaked at 216,260 and 35,136 KiB.
The slow run took 16.06 s, including proxy decoding and encoding.
Each stress case ran once. The 64 MiB file-tool control transfers selected
results only. The normal command still pays for one full base64 transfer and
two stored reads. Increasing the range size reduced round trips
without materially reducing payload traffic.

The preview unit test feeds 100 MiB in 4,093-byte fragments. Peak retained
text is 16,384 bytes for an ordinary preview and 1,048,576 for an expanded
script preview. These are logical bytes per preview. They exclude allocator
slack, the current fragment, transient serialization and other channels.
The transfer has one 512 KiB range outstanding. Native sealing and receipt
verification stream 64 KiB at a time.

[Cancellation samples](cancellation.jsonl) use one warm-up and five samples
on each side of the supervision fix, with the same 100 MiB command paused
at first spill allocation. The baseline here already includes the new
capture code. Times for all control operations start at the first cancel request. The median cancel receipt took 395 µs
before and 174 µs after. After the test releases storage, the median time
to both revocation and proven settlement fell from 2,035 ms to 23.7 ms.
The five new values span 22.5 to 26.3 ms. The command stopped within
98,304 bytes in every sample. The blocked interval itself is controlled by
the test and excluded from the settlement figure.

A separate trace of `held_start_cancelled_before_crossing_writes_no_marker`
showed the pre-start no-ownership frame followed by an outer supervisor
waiting for its two-second acknowledgement deadline. The runner now sends
the acknowledgement on that branch and still reaps the direct child.
The fixture also checks that no business command crossed the start gate.

## Reproduction

Use one checkout at a time. To measure the baseline, copy
`tests/boundary/background/text_spill.rs` and the benchmark script from the
implementation into a clean baseline checkout. Omit the optional
`RUSTX_CAPTURE_REUSE` block from the fixture because it invokes the new
verified reader. Only the selected ignored test runs. The provider emulator and supervisor
binaries must be available as described in [DEVELOPMENT.md](../../../DEVELOPMENT.md).

```sh
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
python3 test-support/prepare_native_tests.py -- cargo test --locked \
  -p rustx --all-features --lib --no-run
taskset -c 0-7 python3 benchmarks/runtime/tool-output.py "$LIB_TEST" \
  --warmups 1 --samples 5 --strace > samples.jsonl
```

Set `LIB_TEST` to the just-built library test executable with staged siblings.
The separate strace run records counts and never contributes a timing
sample. For interleaved timings, keep the two executable directories.
For each size (index i from 0) and sample (j from −1 through 4), call the
script for that size with `--warmups 0 --samples 1` on each executable.
Run the baseline first when i + j is odd. Record j as the sample number.
Run the provider check with Python 3.12, `websockets` and the matching
product binary beside its helpers. The baseline exits with four failed
counts after printing all seven records.

```sh
PYTHONPATH=test-support/fake-provider/src taskset -c 10,11 python3 \
  benchmarks/runtime/tool-output-wire.py "$RUSTX"
PYTHONPATH=test-support/fake-provider/src taskset -c 10,11 python3 \
  benchmarks/runtime/tool-output-wire.py "$RUSTX" --escaped
```

For the installed process suite, set `RUSTX_INSTALLED_PRODUCTS` to a staged
product tree and `RUSTX_FILE_TOOL_MEASUREMENT=1`. Run the `process` suite
with `--include-ignored --test-threads=1 --nocapture installed_bash_ installed_native_file_tools`.
For the cancellation comparison run the Execution Client tests with
`--test-threads=1 --nocapture lazy_foreground_allocation_does_not_block_cancel_or_health`
on CPUs 10 and 11. In the before build omit only the no-ownership
acknowledgement in `process_runner.rs`. The observed cleanup latency varies
with scheduling. These figures describe a local unoptimized test build.

For each test name in the projection data, run the corresponding test six
times in a fresh process using the same library executable.

```sh
taskset -c 10,11 /usr/bin/time -f '%e %U %S %M %x' "$LIB_TEST" \
  --test-threads=1 "$TEST"
cargo test --locked --all-features -p rustx --test tools -- \
  a_real_managed_child_negotiates_the_modern_mcp_revision
```
