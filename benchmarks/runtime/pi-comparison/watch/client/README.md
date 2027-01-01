# rustX Web console store benchmark

Run from the checkout root with a matching v109 binary, Python 3.12 with websockets,
Node 26 and web-console's installed dependencies. The launcher imports the existing
pi-comparison fixtures and uses the local jiti executable. Each run creates a new
temporary home, local workspace, HTTP model fixture and loopback App Server.

```sh
OBS_MODE=read OBS_COUNT=4 python3 -B benchmarks/runtime/pi-comparison/watch/client/bench.py target/debug/rustx
```

Select text, read or history and 0, 1 or 4 Web clients. Only retain PHASE lines
from successful processes. The independent sender receives status only and checks
the final two replies via one history read after timing. Each Web client uses a
real AppServerClient, the single-session admission callback from message-search.spec.ts
and its own native WebSocket within one Node process. The test excludes React, browser
layout, app shell admission, process startup and module imports.

- After four text turns, first includes connect, initialize, attach and following
  with the latest answer in the history page. More connects three clients in parallel.
- Live includes a stdio round trip to the sender, submission through active then
  idle status, and all stores following with that exact completed attempt and
  answer in history. Read also verifies the provider received the native file contents.
  With zero clients the endpoint is sender idle.
- Detach disconnects all Web sockets. Gap submits one text turn through sender idle.
  Reconnect reuses only the first store and requires its page to include the gap answer.
- History uses 32 warm text turns, first and optionally more, then one loadEarlier
  gesture on the first client only. The first 8 entries plus 56 older entries must match all
  32 question and answer pairs in order. The action requests a page of 32
  and then a page of 24. Only positive observer counts participate in the
  history matrix.
- Reopen follows reconnect or history. All stores are disposed before timing.
  A new store connects to the same running session and follows the latest answer.
  This starts with 8 entries even if the reconnect restored a larger cache.

With OBS_TIER=browse each store only requests passive history. OBS_TIER=restart
also kills and relaunches the server after warmup and before timing. Passive
requests load 8, 12 or 64 rows for text, read and history respectively. These
cases forbid thread/resume, session/subscribe and session/checkpoint. Reopening
uses a new store in the same process. A passive reader need not share an active
Host view.

Elapsed times are wall microseconds. Counters sum across all Web clients, including
already connected ones. Bytes counts inbound UTF-8 JSON payloads including responses,
excluding framing, handshakes, sender and model. Notifications counts unsolicited
frames, views counts session/view, and publishes counts store listener invocations.
Sizes lists retained transcript entries per store, excluding disconnected stores. Entries
is their sum. entries_bytes measures compact JSON for the first following
store's entry array and earlier_bytes measures the prefix added by pagination
(earlier entries). Both are computed after timing. Trailing counts traffic while draining outstanding Web requests after
the endpoint, excluded from elapsed time and the primary counters.
Use drained_bytes for endpoint plus trailing inbound bytes. Asynchronous
notifications can vary by scheduling. The per-method `inbound` breakdown
splits requests from view pushes. For the quiescent first, more, reconnect
and reopen steps, the active Web adapter requires a nonempty checkpoint and
zero session/view pushes both before and during drain. The online turn can
publish multiple views. SQL metering is opt-in.

## SQLite executions on Linux

Build in a separate target directory. The final link wraps rusqlite's
sqlite3_open_v2 to install SQLite statement, row and profile callbacks on each connection in the App Server
and its in-process Host, plus the separate Execution Client. This uses the
bundled SQLite. Both binaries open the same temporary trace via XDG_DATA_HOME
set to the benchmark home's default .local/share directory. Use a fresh object path
after editing meter.c because Cargo does not track external linker inputs.

```sh
p=benchmarks/runtime/pi-comparison/watch/client
export CARGO_TARGET_DIR="$PWD/target-client-meter"
mkdir -p "$CARGO_TARGET_DIR"
obj=$(mktemp "$CARGO_TARGET_DIR/meter.XXXXXX.o")
cc -Wall -Wextra -Werror -O2 -c "$p/meter.c" -o "$obj"
cargo build --locked --offline -p rustx-process-supervisor --bin interactive-supervisor
for bin in rustx-execution-client rustx; do
  cargo rustc --locked --offline -p "$bin" --bin "$bin" -- -Clink-arg="$obj" -Clink-arg=-Wl,--wrap=sqlite3_open_v2
done
OBS_SQL=1 OBS_MODE=text OBS_COUNT=0 python3 -B "$p/bench.py" "$CARGO_TARGET_DIR/debug/rustx"
```

Set OBS_SQL_EVIDENCE to an absolute file path to append one JSON line per phase
with PID, database basename and sqlite3_sql templates. SQLite leaves parameters
unexpanded. SQL literals remain in templates. Use only with these fixtures.

The launcher brackets each phase through the outstanding Web RPC drain. SQL
includes background activity in that interval. The `after_endpoint` counters
are a subset of those totals, from the visible answer to the same drain
boundary. Subtract them to isolate work through the answer. Warmup, module imports, final
history assertions and teardown are outside the live interval. Ignore elapsed
times with metering enabled. Each trace counts one statement execution regardless
of rows, excluding trigger comments. The select field counts SELECT and WITH,
dml counts INSERT, UPDATE, DELETE and REPLACE, txn counts transaction and
savepoint statements, pragma counts PRAGMA and other covers remaining verbs.
sql.conversation counts store.sqlite, sql.other sums other databases and
databases gives the breakdown by basename. Live and gap require positive
conversation reads, writes and transaction statements to detect a missing meter.

Each statements entry has a matching work object and thread name at the
same index. Linux truncates thread names to 15 bytes. The search_worker
subtotal identifies the dedicated search backfill thread. Its work remains
in the database totals. A startup scan can finish during a later operation.
Report the inclusive range and the background contribution separately.

Executions are charged at completion (including reset or finalize), so a cursor spanning
phase boundaries belongs to the phase where it closes. The meter samples SQLite
statement counters at entry and completion, leaving cached counters intact.
Repeated bindings and interleaved cursors are independent.

- Per statement, vm counts VM steps and rows counts actual result rows emitted,
  including RETURNING. For comparison with pi.mjs, phase and database totals
  restrict vm to SELECT/WITH and DML and rows to SELECT/WITH. The vm_all and
  rows_all totals include every category.
- sort counts sort operations. fullscan counts SQLite full table scan steps,
  not rows visited through indexes. trigger_traces counts nested trace comments
  on the parent statement, including trigger entry and body statements. SQLite
  includes their VM work in the parent and exposes no separate trigger VM total.
- payload_bytes sums result values across all categories, counting UTF-8 text
  and blobs by byte length, integers and doubles as eight bytes and NULL as zero.
  It excludes column names, object overhead and JSON encoding. Use the Web
  bytes metric separately for serialized inbound traffic.
