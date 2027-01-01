# Subscription benchmark

From the checkout root use Python 3.12 with websockets, Node 26 with SQLite
statement statistics, installed web-console dependencies and the built Pi checkout
from PI_WORK.md. Use a compiled rustX test executable containing the ignored
`driver_sql_work` test from `watch/rustx.rs` and a matching standalone rustX binary.

```sh
TEST_BINARY=$(bash benchmarks/runtime/pi-comparison/watch/build.sh /tmp/watch-host)
python3 -B benchmarks/runtime/pi-comparison/watch/run.py \
  --rustx-server "$TEST_BINARY" --rustx-client "$RUSTX_BINARY" \
  --pi ../ref_harnesses/pi --rounds 10 --seed 782 --out /tmp/watch-results
```

Both commands need fresh output directories. The build script takes the
current commit, installs the ignored measurement module in a private source
copy and prints the test binary path. Set CARGO_TARGET_DIR to reuse a build.
Keep the source and target directories until the measurements finish.
For Web SQL, follow the [client build instructions](client/README.md) and add
`--meter-client`. It instruments both the App Server and Execution Client.
For a separate timing run, use the ordinary release binary and `--timing`.
This skips the instrumented Host, leaves Pi database methods untouched
and omits SQL metrics. The 75 remaining cases keep their correctness checks.

```sh
python3 -B benchmarks/runtime/pi-comparison/watch/run.py --timing \
  --rustx-client "$RUSTX_BINARY" --pi ../ref_harnesses/pi \
  --rounds 10 --seed 782 --out /tmp/watch-latency
```

For a smoke test add
`--filter '^roam-client/read/4$'` and use one round. The regex matches
`endpoint/mode/count` and always includes the matching zero-observer control
for live samples. `--watch-dir` selects the directory containing the rustX
test source and client launcher for out-of-tree development.

The default `--pi-window 8` matches text history by visible entries. Run
`--pi-window 50 --filter '^(durable|roam)'` separately for native Roam
sizes. The matched run changes only the benchmark adapters. It supplies
Durable's optional window on the running harness (Roam's AgentConversation
normally omits it), and caps the feed's entries request at 32 before calling
Roam. Its contract permits 1–100. Both runs use the real ConversationModel
and its loadEarlier at client and page tiers. The direct harness tiers use
Conversation.entries with the same limits, independent of Durable's optional
ConversationTranscript helper, which defaults to 50 per older page.

Each unfiltered round shuffles 83 cases and runs one process at a time with a new home,
workspace and database. Active endpoints run text with 0, 1 and 4 observers. Passive browse and restart use 1 and 4.
The probe returns empty content and the read tool loads `fixture-read.` from
`note.txt`. Pi runs both tools, rustX server runs probe and rustX client
runs read. History uses 1 and 4 observers with one pager.

| Endpoint | Observed layer and live endpoint |
| --- | --- |
| rustx-server | In-process Host attachment through native attempt settlement and a settled session view per subscriber |
| rustx-browse / rustx-restart | Passive Web history, with restart relaunching the server before first. No live subscription. |
| durable-harness | Durable conversation view through submission completion, idle and the latest answer |
| roam-harness | Roam Harness Worker with direct Durable conversation observers through the same checks |
| roam-server | Sessions AgentConversation view watch through idle and the latest answer |
| roam-client | Session feed with a ConversationModel per observer through idle, the latest answer and flushed callbacks |
| roam-page | ConversationModel over separate worker and server Chord links, including reconnect of existing replicas |
| rustx-client | Loopback App Server and Web console stores through sender idle and the matching completed attempt and answer per store |

Zero observers waits for native settlement, Pi idle or sender idle respectively.
Roam page holds Workspace activity, presence, read marks and the feed through
two in-memory Chord links per replica. It calls the real LiveStore with
setImmediate in place of browser frames. It excludes relay routing, the
composer and browser rendering. The Web console uses independent sockets
and client stores, with the active sender on its own connection. Both
client measurements exclude browser layout and rendering. See client/README.md
for the socket boundary. Compare increments **within one endpoint and workload**.
The different transport, model fixtures, recorder overhead and completion signals
preclude a latency ranking.

After four text turns, first attaches one observer. More adds three, sequentially
in rustx-server and concurrently elsewhere. Live submits the measured turn.
Detach drops all observers. Gap runs one text turn offline. Reconnect waits for
the gap answer with one restored observer. A zero-observer rustx-client
case also records a gap for the sender. Reopen disposes all observers outside
timing and mounts one fresh observer on the same running session, with no
intervening turn. Host reconnect and reopen both use fresh attachments.
At each Host mount the checkpoint may describe an earlier publication.
The timer includes subscribing at its cursor and receiving all updates up
to the exact settled attempt. Live observers
also wait for their unique four-byte answer. An attempt can settle before
the transcript reaches that cut. Each delivery counts. The final page must
include the corresponding message IDs and complete answers. Test this
boundary by running `"$TEST_BINARY" driver_sql_work::reconnect_follows`
without `--ignored`. The test commits a turn between checkpoint and subscription,
then checks both pages on the original cursor.

In the matched live workload the initial minimum is 9 physical entries
because Pi inserts a system entry between the first question and answer.
That yields eight visible messages. The window grows during live updates.
Reconnect and reopen request a minimum of 8 physical entries, all after the
system entry. A restored Roam page retains its merged transcript, so a
reconnect can display more than the incoming window. The nominal window
in window_min identifies the run. Neither reconnect nor reopen restarts
the process or clears worker caches.

History warms 32 text turns. Matched Pi first returns eight entries.
Each subsequent phase (history, history-rest) requests one page and
returns 32 then 25 entries. The last includes the system entry. Native Pi
returns 50 then 15. The adapter checks page boundaries, reconstructs all 65
entries against the original transcript and verifies the 32 question and
answer pairs in order. rustx-server starts with 8, fetches 32 in history and
the remaining 24 in history-rest. rustx-client starts with 8
and fetches 56 in one loadEarlier gesture. Compare the sum of older phases
for full pagination. The summary calls this per-round sum `history-all`.
The last pagination row reports history_total, 64 on
rustX and 65 on Pi. History also ends with reopen.

Pi's visible_entries and visible_bytes count one observer's newly returned
older page in each history phase, otherwise its current entry array, omitting
only the system record counted in system_entries. Bytes are compact UTF-8
JSON of the complete records outside timing, including metadata. They
describe content, not a wire delta or rendered DOM. entries_bytes measures
the observer's array including system, earlier_bytes only the older batch
including system. The Host reports each batch separately. Pi tiers may keep
the older array separate from the active view. Only roam-page measures
actual Chord frames, including both links and side traffic.

Durable's view.ts shares mounted documents and reads a window per attachment.
Roam's agent-conversation.ts shares one Followed view across readers. Its
conversation-model.ts shares the model by feed.view within each client.
A page request goes through entriesOf separately per requesting model.
Thus zero worker selects in more can reflect one shared watch, while an
older page still performs SQL. Use select and rows for actual statement and
result counts. One page request can run multiple statements.

- identity.json records revisions, dirty flags, runtime versions, the matrix,
  seed, and SHA-256 hashes of adapters, binaries and selected dependencies.
- raw.jsonl contains one row per successful phase in execution order. Accept a
  run only after summary.json appears. A failure aborts the run.
- summary.json groups by endpoint, workload, requested observer count and phase.
  It reports sample count, median, minimum, maximum and nearest-rank p95 at 100+ samples.
  live-delta subtracts the same round's fresh zero-observer live measurement
  before summarizing. `gap-delta` compares the offline turn after detaching
  with a turn from a sender that never had detailed observers. Negative
  timing differences can occur.

Elapsed time is wall microseconds. Pi separates worker SQL from other_db.
The rustX server traces session SQL only. Compare vm for SELECT/WITH and DML, excluding transaction commands.
The additional rustX vm_all includes transaction commands. Web console counters measure
inbound UTF-8 frames and store activity, with trailing traffic kept separate.
Notification types differ across layers. Entries is a page size on rustx-server,
the latest first observer size on Pi, and total cached entries on rustx-client.
The raw sizes array preserves individual store sizes.

## Accounting

Compare `select_payload_bytes` for values returned by SELECT and WITH in the
session database. A NULL adds zero bytes, a number eight, a string its UTF-8
length and a blob its byte length. The Host test measures statement and row
counts only. Pi's `result_bytes` uses a separate JSON representation of result
objects. Row counts record SQLite output, excluding internal index visits.
VM instruction counts vary with SQLite version, schema and query plans.
They do not predict a wall time ratio.

For each visible batch the Node adapters run JSON.stringify and UTF-8 byte
counting eleven times outside the request clock and record the median in
`encode_ns`. The native Host uses serde_json. Pagination sums two Pi page
encodings and measures one combined batch on Web. During live updates each
client reports the first observer's entire retained array. For transmission
costs use Web `drained_bytes` or Roam `chord_down_bytes`. The latter covers
both Chord links. The former includes responses to outstanding calls. Neither
measures TLS, compression, browser layout or rendering.
