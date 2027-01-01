# Opening, inspecting and changing a conversation with 100,000 messages

A fifth-generation branch took **30.27 seconds** to become interactive
on a cold server. With the revised reader it took **0.46 seconds**.
The browser can select a quiet conversation, page through it and open
Trace without starting an execution runtime.

These results come from [four pairs](resume-profile/README.md). Each
uses two copies of the same stopped store, including its WAL. We reversed
the order on alternate runs. Each run opened the app and connected before
clicking the Session. The one-second goal applies here to the **time from click
to usable controls**. It excludes launching Chrome, loading the site
and setting up the connection. [Server startup](resume-profile/README.md#server-startup)
has its own clock.

In 32 cold opens of quiet history on the revised server, the first
answer was visible in 271–481 ms. All 32 were interactive in under a
second. The slowest took 500.038 ms.
The median was 369 ms and the p95 was 473 ms. The original server met
the goal in 8 of 32 opens. A killed process needs separate treatment.
The revised server met the goal in 4 of 8 of those opens on the original
measurement clock. The slowest took 1.21 seconds.

The [1,000-message control](resume-profile/control.md) and the
[100,000-message sample from the new writer](resume-profile/current.md)
are separate single pairs. The 32 quiet opens and eight recovery opens
above all used the original writer.

## Opening and sending

The [opening times](resume-profile/README.md#browser-opening-times)
separate the first visible answer, editable controls, the subscription request
and the resume RPC. With a warm server, the old version could reattach to
a live runtime in 10–12 ms. Fresh observation was slower in those cases.
The median warm open on the fifth branch rose from 269 to 449 ms.
On a cold server, loading the previous page on that branch fell from
52.49 seconds to 537 ms. Showing its trajectory fell from 1.87 seconds
to 855 ms. Neither read rebuilt a model request.

The first table combines opening with reaching the local provider on the
first send. We add the two intervals for each pair **before** computing
medians and p95s. This excludes the pause between gestures and time in the
model. The second table includes every cold open, including those for
editing and paging. Its last two columns start when we release the
provider and stop when the answer appears. All intervals are milliseconds.

| Scenario | Open plus first request before (ms) | After (ms) | Before range | After range | Faster pairs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before compaction | 2,210.5 / 2,281.4 | 2,363.9 / 2,435.9 | 2,139.9–2,281.4 | 2,310.3–2,435.9 | 0/4 |
| After compaction | 7,689.1 / 7,715.2 | 1,869.7 / 1,879.8 | 7,677.3–7,715.2 | 1,853.8–1,879.8 | 4/4 |
| Fifth branch | 36,846.4 / 37,290.8 | 5,537.5 / 5,667.6 | 35,020.1–37,290.8 | 5,366.5–5,667.6 | 4/4 |
| After SIGKILL | 7,724.8 / 7,750.0 | 1,820.5 / 2,063.1 | 7,697.0–7,750.0 | 1,553.0–2,063.1 | 4/4 |

| Scenario | First visible range after (ms) | Interactive range after (ms) | Under one second | Model release to visible reply before (ms) | After (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before compaction | 270.7–295.7 | 308.7–394.3 | 8/8 | 461.7 / 471.0 | 477.6 / 487.0 |
| After compaction | 300.6–352.3 | 317.5–370.9 | 12/12 | 235.5 / 245.8 | 203.8 / 212.5 |
| Fifth branch | 431.6–480.9 | 448.6–500.0 | 12/12 | 1,485.7 / 1,585.5 | 130.0 / 178.8 |
| After SIGKILL | 253.6–320.0 | 704.0–1,208.5 | 4/8 | 232.1 / 252.4 | 219.6 / 228.3 |

Before compaction, opening and sending together took 153 ms longer at
the median. This happened in all four pairs. The browser now checks
submission intent and establishes the live subscription when the user
sends. On this path, the median time from Send to dispatching
`turn/start` rose from 66 to 533 ms. The median interval from dispatch
to the provider changed much less, from 1,470 to 1,489 ms. The delay is
concentrated before dispatch. The [server timers](resume-profile/README.md#where-the-server-spent-time)
also show why counting the rows returned by the resume RPC would miss it.

In the other three cases the combined wait fell in every pair.
On the fifth branch the revised server read the parent once, down
from 13 times. The original open decoded 1,300,169 canonical records.
The revised open decoded zero on this path. Sending still decoded
200,026, twice the size of the inherited prefix. These counts cover
the instrumented [bootstrap and lineage paths](resume.md#what-must-finish-before-the-first-send).
They exclude decoding the visible page and constructing the provider
payload. A cold branch activation still has work proportional to
inherited history. An idle page needs [indexed seeks and a window](resume.md#cold-window-cost).

The revised browser issued 15, 18 and 14 RPCs respectively before
dispatching the turn in the three scenarios below. Some overlapped.
In every run the four calls shown here finished in sequence. These are
medians from four copies per scenario. Each RPC column measures the interval from sending the
call to receiving its response. The final column starts at the click
and includes client work between calls. Its values are independent
medians. Recovery had already attached when we clicked Send.

| Scenario | Submission intent (ms) | Read session (ms) | Resume (ms) | Subscribe (ms) | Click to dispatch of `turn/start` (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before compaction | 53.2 | 14.4 | 178.5 | 92.9 | 533.3 |
| After compaction | 50.4 | 14.6 | 346.2 | 88.9 | 710.9 |
| Fifth branch | 55.6 | 20.8 | 1,876.3 | 106.5 | 2,249.1 |

## Trace, editing and Fork

On the original branch, the median time to open the trajectory rose from
356 to 367 ms. The Request tab first appeared in 64 and 65 ms respectively.
The time for its fields to finish loading fell from 1,434 to 146 ms.
Those reads previously reconstructed the entire request 14 times. The
revised reader reconstructed it zero times. The first input appeared in
67 ms, down from 230 ms. The historical tool result still showed the
saved bytes after the file on disk changed.

Each pair contained 24 content checks. Both servers returned matching
bytes or digests for 13 of them. The reference returned
`observation_unavailable` for the other 11. These failures include
the complete detail from the native test and reads of the request
before compaction. The revised reader supplied all 24. There is no
baseline latency for a **successful** read of that large detail.

- [Before compaction](resume-profile/README.md#request-before-compaction),
  the summary took 191 ms. A message on a fresh reader took 153 ms.
  A 96,885-byte value took two RPCs and 167 ms. None of these reads loaded
  the full selected input or rebuilt the complete model request. The full
  94,419,675-byte response took 6.52 seconds in 1,441 calls. Only the
  first part rebuilt the request. A repeat took 4.51 seconds and made
  zero reconstructions. Sending all those bytes still costs time.
- [After compaction](resume-profile/README.md#request-after-compaction),
  the summary fell from 187 to 53 ms and a message on a fresh reader
  from 94 to 19 ms. Neither required a reconstruction. The complete
  743,497-byte detail fell from 5,662 to 79 ms across 12 calls. The
  reconstruction count fell from 62 to one. Reading the full detail
  again took 38 ms and required zero reconstructions.
- [Edit and retry](resume-profile/README.md#on-demand-execution) fell
  from 22.41 to 6.74 seconds on the original branch and from 22.24 to
  8.33 seconds on the fifth. The independent Fork fell from 114.55 to
  16.86 seconds. The driver checked that the old answer stayed on the
  source branch and that the new input excluded the replaced exchange.
  Each send, edit or regeneration issued one `turn/start` and reached
  the provider once. Returning to a new child can involve two separate
  attachments, one to authorize the change at the source and another
  to use the child. [Copying history](resume.md#slow-edits-and-forks)
  and checking provenance still cost time even with zero reconstructions.

On the revised build, `thread/fork` itself took 13.32 seconds at the
median, 78–80% of the whole gesture in individual runs. Resuming the
source took 453 ms and resuming the new session took 2,239 ms. For an
edit, `session/branch` took 1,644 ms on the original and 1,754 ms on the
fifth branch. The browser dispatched the edited turn 3,861 and 5,357 ms
after the click respectively. The RPC intervals include server work
and transport. They cannot isolate the cost of copying bytes.

## Checking the recovery clock

The eight recovery opens above use Playwright's retrying assertions.
We kept those results. To see whether retries could hide earlier
readiness we made [16 more cold opens](resume-profile/recovery-clocks.jsonl)
on copies of a single new crash image. We reversed the server order
every pair. Each open measured both the original check and a second
check that sampled after each animation frame. The second check required
the interrupted prompt, previous reply, composer and Edit button to be
visible, the composer to be editable, Edit to be enabled and a subscription
request for the original conversation. Each open had one resume, one
subscription, no turn start and zero complete request reconstructions.

| Server | Readiness check | Median (ms) | Range (ms) | Under one second |
| --- | --- | ---: | ---: | ---: |
| Reference | Automatic retries | 1,197.3 | 1,178.0–1,215.2 | 0/8 |
| Reference | Frame samples | 1,124.1 | 1,099.4–1,207.4 | 0/8 |
| Revised | Automatic retries | 1,041.2 | 774.1–1,364.4 | 4/8 |
| Revised | Frame samples | 813.4 | 789.0–963.2 | 8/8 |

On four revised opens the retrying check finished 401–448 ms later.
On one it finished 15 ms earlier. Concurrent sampling itself can change
scheduling. Controls were usable within a second on every revised frame
sample, but the original check still exceeded a second four times. These
additional opens on one image cannot establish a one-second bound on
recovery.

To repeat the diagnostic, apply the [recovery overlay](resume-profile/recovery-clocks.patch)
with `git apply --unidiff-zero` to a clean copy of the revised driver
and provider fixture. Run the forward command under
[Reproducing a pair](#reproducing-a-pair) with a new output file.
It keeps only the calls needed to prepare the crash image and check
recovery. Use the same unmodified Web build and instrumented servers.

## Scope and interpretation

The reference is [48606b7dd](https://github.com/Caismis/rustX/commit/48606b7dd14780c9a6258d8429d717669890fd48).
The revised server is [3da04aacb](https://github.com/Caismis/rustX/commit/3da04aacb7a409815e4e97df11a53fb5ed330b32).
Both servers use the same production Web client and the same
[driver](../../app-server/history-reads.mts) from the revised build.
The driver copies each stopped database and WAL for both sides of a pair. Across
pairs the fixture generates fresh sessions and request IDs. All server
measurements here use the same release flags, CPU affinity and opt-in
instrumentation. The separate [multi-session comparison](final.md) has
a different baseline and build profile.

The [subsequent integrity fix](https://github.com/Caismis/rustX/commit/000b10a0adbb296b428e45609b8646a067f44ec3)
shares the native journal decoder and checks an additional indexed
anchor on an observed request miss. It keeps optional Trace metadata
out of native recovery. We tested that change separately. The release
timings here predate it.

The paired tables use milliseconds. Two numbers separated by a slash
give the sample median and nearest-rank p95. With this sample size p95
is the maximum. Parentheses show the range. A single observation has no
percentile. Columns with a right arrow report counts before and after.
A single count applies to both builds unless marked otherwise. A range
of counts reports minimum and maximum across runs.

**Full inputs** measures how often the reader loads a complete frozen
selection. **Reconstructions** measures how often it rebuilds the entire
ordered model input. **Originals resolved** includes direct lookups of
individual original messages for a single field. A field
read can resolve the selected bytes directly without touching the other
messages. These counters do not count every SQLite row. The [window checks](resume.md#cold-window-cost)
measure SQLite VM work separately.

## Why the full request needed another fix

In an [intermediate run](resume-profile/intermediate.jsonl), the reader at
[add2387eb](https://github.com/Caismis/rustX/commit/add2387eb7efb5c00df136f6c78cd928d0ea388b)
reconstructed the pre-compaction input once. The 94,419,675-byte response
still took 152.77 seconds across 1,441 RPCs. The repeat took 150.98 seconds
with zero reconstructions. After the first fragment the median RPC took
104.1 ms. We stopped that series after the first pair and excluded it
from the final comparison.

The [old outcome lookup](https://github.com/Caismis/rustX/blob/add2387eb7efb5c00df136f6c78cd928d0ea388b/crates/rustx-durable/src/sqlite/observation_request.rs)
joined the request document for the outcome header and again to size
each of three fields. On an existing reference database, looking up the
terminal for start 4 returned sequence 5 in 27.824 ms. The lookup read
40,844,198 bytes according to Linux `/proc/self/io` `rchar`. Looking up
the same terminal by request identity took 0.025 ms and 2,994 bytes.
These are medians of three warm SQLite calls after an untimed read.
The counter includes reads from the operating system cache. It does
not measure physical disk transfers.

A second experiment isolated the table layout. With SQLite 3.45.1, we
copied the same documents and 1,938 revisions into two databases with
512-byte pages and a 2,000 KiB SQLite cache. The only schema difference
was `WITHOUT ROWID` on `document_revisions`. Both query plans used the
primary key `(document_id, seq)`. In the older layout the key search could
read overflow pages of very large records, even for a small result.
These medians use three calls following one warm-up. The last row
forces SQLite to visit the whole 20,206,190-byte value.

| Value selected at revision 1 | Previous ms | Current ms | Previous bytes read | Current bytes read |
| --- | ---: | ---: | ---: | ---: |
| `request_summary`, document 8 | 22.941 | 0.006 | 40,834,643 | 1,175 |
| `kind`, adjacent document 7 | 11.138 | 0.002 | 20,466,431 | 133 |
| Length after concatenating the content with an empty string, document 8 | 36.126 | 13.196 | 61,198,406 | 20,364,933 |

The two-table copy grew from 72,523,776 to 72,532,480 bytes. The
[declaration](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/records/sql.rs) keeps the
unique, non-null composite key and uses a rowid table for new stores.
Opening an existing file leaves its layout intact. In particular, all
four primary pairs measure old files. The [revised writer](resume-profile/current.md)
changes the selected input representation as well as the physical
layout. Its results cannot isolate the effect of the layout.

The production change removes the repeated document lookup in both
layouts. The [reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/frozen_read.rs)
uses the verified identity at request start. A terminal contributes to
a response only after its own sequence is visible. A later fragment
can use the same verified outcome and predecessor. The
[boundary tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/input_tests.rs)
move the read cut backward and corrupt the sources between reads. The
[field tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation/tests/event_probe.rs)
compare disjoint pieces of a long failure and optional generation
evidence with the canonical serialization.

### Cost of the extra primary key index

The [warmed turn test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/host/tests/commit_count_tests.rs)
truncates the WAL after one ordinary turn. It counts outer write commits
and checks the size of the WAL after the next turn settles. We ran it
three times per build with the same test profile, then traced one more
run with `strace -f -y -s 4096 -x -e trace=pwrite64,ftruncate`.
All four runs on each build returned the same numbers.

| Production path | [Previous bytes](https://github.com/Caismis/rustX/commit/add2387eb7efb5c00df136f6c78cd928d0ea388b) | [Revised bytes](https://github.com/Caismis/rustX/commit/3da04aacb7a409815e4e97df11a53fb5ed330b32) | Frames before / after | Commits on both |
| --- | ---: | ---: | ---: | ---: |
| Text | 56,848 | 58,456 | 106 / 109 | 3 |
| One tool | 124,384 | 124,920 | 232 / 233 | 6 |
| Queued follow-up | 118,488 | 120,096 | 221 / 224 | 6 |

A WAL has a 32-byte header. Each frame occupies 512 bytes plus a
24-byte header. We replayed the captured page writes at commit
boundaries and mapped page numbers with SQLite `dbstat`. The text
turn added two writes to the composite primary key index and two
table page writes. It saved one overflow page write. All changed
counts belonged to `document_revisions` and its index. The previous
108-frame budget allowed two spare frames. The revised test caps
text at 109 frames and leaves the other two caps and all commit
counts unchanged. The separate [store test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/turn_write_work_tests.rs)
uses a different fixture. Its text turn went from 135 to 134 frames
and its tool turn stayed at 289.

Run `cargo test --locked -p rustx --lib --all-features -- commit_count_tests::warmed_ --test-threads=1 --nocapture`
at both revisions. The revised reader printed its measurements and
failed the old text budget before we updated the test.

## Environment and exclusions

Both servers used rustc 1.100.0 on Linux 7.0.0-43-generic, an Intel
Core i9-14900K and 131,513,068 KiB of RAM. Node 24.22.0 drove Chrome
157.0.8103.38 on CPUs 0 to 7. The [file store](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs)
used WAL, NORMAL synchronization and 512-byte pages. The builds used the
same locked dependencies, release settings and opt-in counters. These
are instrumented measurements. The [native audit](../../app-server/history-reads.mts)
also uses a separate test binary in the development profile. Its times
are reported independently of browser and RPC times.

The reference server has SHA-256 `db2564ee60437f4b7a67006c29e15a85d843a97061b2d7d26fd8746f82da48a5`.
The revised server has SHA-256 `d3128cac4b51bb4478eef143f97ee315779410cfea24701019ee0c8259645a6a`.
The [Web and driver revision](https://github.com/Caismis/rustX/commit/3da04aacb7a409815e4e97df11a53fb5ed330b32)
includes the preview restoration fix and the final measurement clocks.
At that revision, the native sources, protocol and dependency lock
matched the revised server build. The driver has SHA-256 `85d790abed34d6a024d82c127e9c333c9cd5897a87160e9bcdaba789985b342a`.

We discarded earlier development runs. One clicked the wrong retry
control. Another did not verify two consecutive visible frames.
A separate timing probe delayed the return of the click promise. The
earlier driver waited for that promise to start looking for the answer
and the local provider request. The measured driver starts those waits
alongside the click. It also checks that both editing controls are
visible. No earlier clocks contribute to this comparison.

## Workload

Start a local App Server and an empty session in a temporary workspace.
Stop the App Server and append the same 100,000 canonical user messages
as [the storage experiment](../storage/README.md), including a 96,000-byte
CJK value. The fixture sets the local model's context window to
16,000,000 tokens. This leaves room to inspect the uncompressed
selection. The [automatic compaction experiment](long-context.md) uses
a separate one-million-token window. Submit two turns through the
running product. Stop the server to save the session before compaction.
After restarting, compact through the ordinary manual command, complete
a file read and answer, then submit the message to edit.
The HTTP fixture supplies model responses and usage. After the read, change
the file on disk. Opening the tool result must still show the saved bytes.

Save the stopped runtime. Fork five times within the session at the
closed response and save a second image. From the original, start a
fifth turn and send SIGKILL to the App Server while the HTTP fixture
holds the response. Copy this crash image before recovery. The four images contain
only the sessions directory, including the databases and WAL files.
Both builds use the same copies. The live host manages all process
ownership and settlement records, which cannot be replayed as session
data. Recovery must display the interrupted prompt and its frozen
input, leave its outcome incomplete and send no further request to the
provider.

The independent Fork button makes a new session. Edit and Regenerate
must each make a different node, send the revised text and the previous
answer and leave the superseded exchange out of the model input.
Regenerate targets the controls owned by the new branch. The driver
also checks the original closing message ID after each operation.

The startup clock runs from spawning the App Server until its listener
is ready. Its counters include the first connection and diagnostic call.
A cold open starts with a new server process. It can benefit from the
operating system's page cache. A warm open uses the same server with a
fresh browser context. The clocks start just before clicking the session.
The first visible answer must pass a hit test in the selected session on
two consecutive animation frames. We record when the composer allows
editing and the Edit button is enabled. On the live path, interaction also requires a subscription request
for the selected conversation. On the observation path,
the driver checks that opening, paging and reading Trace use no resume,
checkpoint or subscription. For recovery the interrupted prompt must
be visible. Opening excludes process startup, loading the site and
connecting.

The first send uses a fresh copy for each of the four cold opens.
The driver waits for the open requests to settle, reads the counters
and provider state, fills the composer and clicks Send. It asserts
exactly one request. For Send, Edit and Regenerate it releases the HTTP
fixture immediately when the expected model request arrives. It measures
the interval to that request, the interval from release to two visible
frames and the entire click to display. Client work can overlap the
response. These measurements include local HTTP and browser overhead.
They cannot predict remote model latency. The final checks for ready
controls and background work run outside the visible reply interval.

The original session after compaction and the interrupted
copy use the summary. For this fixture the fifth branch selects the
original messages. It inherits the history of compaction but has no local
activation. We preserve that selection on both builds.

The RPC measurements start with a separate App Server process for
each build. A fresh reader uses a new WebSocket to the running process.
The warm single message comes from the page just inspected. The field
read asks for the text inside that message. A split read crosses 64 KiB
in a single message. Each detail stream reads to its reported end.

Diagnostic counters are sampled outside each timed interval. They count
work across the App Server process, including
concurrent requests. We record browser requests until outstanding work
finishes, excluding the continuous live trace poll. The first visible
panel may precede completion of its field reads. The time to observe
settlement includes an 80 ms polling interval. Only the instrumented
build exposes these counters.

The native reader fetches the complete frozen detail in 64 KiB
chunks on one store handle. The public history API independently
reconstructs the model request. The native test uses the development
profile. It checks the reconstructed input digest across builds. On the
revised reader it also compares the complete stream against an independent
serialization of the frozen request outside the timed interval.

The release binaries serve the browser and RPC runs. Each reader asks
for the request headers, first and last pages, one message and a field,
then streams the complete detail twice. The assembled detail includes
the outcome available at that read cut. The driver checks lengths,
offsets, EOF, identity, message count and agreement between single-message
and complete reads. It compares digests whenever both builds return
content. For the original build only, the driver records a failure if a
100,000-message request before compaction returns
`observation_unavailable`. Other errors in these operations abort the run.

## Reproducing a pair

Use a clean Linux checkout at each named revision. Build sequentially.
The [older](resume-profile/before.patch) and
[newer](resume-profile/after.patch) overlays add stage timers and counters
to temporary source trees. Set `PROFILE_PATCH` to the absolute path of
the matching file. Keep `RUSTX_DIAG_SQL` unset. The source trees used
for native API checks remain unmodified. The release programs serve the
browser and RPCs. The test binary seeds canonical messages and measures
the native APIs. Keep all auxiliary executables beside the App Server.
The examples use Bash. Set `OUT` to a different absolute directory for
each build.

```bash
set -euo pipefail
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
mkdir -p "$OUT"
git rev-parse HEAD > "$OUT/revision"
export CARGO_TARGET_DIR="$PWD/target"
mkdir "$OUT/source"
git archive HEAD | tar -xf - -C "$OUT/source"
(
  cd "$OUT/source"
  git apply --unidiff-zero "$PROFILE_PATCH"
  CARGO_INCREMENTAL=0 cargo build --locked --release --workspace --bins --features issue-387-profile
)
cp target/release/{rustx,rustx-execution-client,interactive-supervisor,bash-supervisor,rustx-code-mode-worker,workflow-renderer} "$OUT/"
cargo test --locked --all-features -p rustx --lib --no-run --message-format=json > "$OUT/artifacts"
python3 - "$OUT" <<'PY'
import json, pathlib, shutil, sys
dest = pathlib.Path(sys.argv[1])
binary, = [r['executable'] for r in map(json.loads, (dest/'artifacts').open())
           if r.get('reason') == 'compiler-artifact' and r['target']['name'] == 'rustx'
           and 'lib' in r['target']['kind'] and r.get('executable') and r['profile']['test']]
shutil.copy2(binary, dest/'tests')
PY
```

Run the [paired driver](../../app-server/history-reads.mts) from the
checkout containing this report, with Web and TUI dependencies installed. Set `OLD` and
`NEW` to the two output directories. Use a fresh output file per run.
The last argument selects the program that writes the five requests.
Keep it fixed when swapping the order of the readers. Set
`RUSTX_CHROME_BIN` if Chrome is installed elsewhere. Run without other
benchmarks or builds on the same cores.

```bash
pnpm --dir web-console build
export RUSTX_REQUIRE_PROVIDER_EMULATOR=1 RUSTX_MEASURE_ARCHIVE_RPC=1 RUSTX_MEASURE_BROWSE=1
nice -n 10 taskset -c 0-7 node benchmarks/app-server/history-reads.mts \
  "$OLD/tests" 100000 run.jsonl "$OLD" "$NEW" "$OLD"
```

For the reverse run, exchange the first two binary directories, keep
the final seed argument fixed, and set `RUSTX_MEASURE_BROWSE=0`. This
index identifies the build expected to offer observation. The driver
checks actual reads and fails if they disagree. Use 1000 for the
small control. Without `RUSTX_MEASURE_ARCHIVE_RPC=1`
the driver omits the two complete RPC streams before compaction.
