# Multi-session measurements

[Tracking issue](https://github.com/Caismis/rustX/issues/774) and
[measurement plan](https://github.com/Caismis/rustX/issues/779).
The [baseline](baseline.md) records failures, sample counts and costs.
The [final report](final.md) compares the same workloads after integration,
including idle tabs, active execution and recovery after failures.
For a single large Session, see the [100,000-message comparison](history-reads.md),
the [read path and its limits](resume.md) and the [write measurements](long-context.md).
The [question comparison](interactions.md) tracks reads, delivery and recovery.
The [acceptance checks](acceptance.md) follow commands and effects across restarts.
The [history comparison](history.md) follows the original bytes across turns.
The [status comparison](status.md) measures work during load and retirement.
The [display comparison](visibility.md) counts tabs, attachments and runtimes.
The [validation review](simplification.md) covers checkpoint reads, Skill
selection and search across the integrated changes.
The [ownership map](ownership.md) lists the data that must survive a lost view.

## Reproduce the workload

Run from the repository root on Linux with Python 3.12, websockets 10.4,
Node 24, the locked Web and TUI dependencies, Chrome and uv. Use a new output
directory for each run. Keep the working directory, local provider logs,
Playwright trace, tokens, database copies and RPC payloads private.

```sh
out=$(mktemp -d)
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export RUSTX_REQUIRE_PROVIDER_EMULATOR=1
cargo build --locked --workspace --bins
(cd test-support/fake-provider && uv sync --frozen)
pnpm --dir web-console build
(cd web-console && RUSTX_SESSION_COST=1,5,20,50 node_modules/.bin/vitest run test/session-cost.test.ts --maxWorkers=1 --reporter=verbose)
RUSTX_BINARY_PROFILE="dev, default features, debug=0" node benchmarks/app-server/measure.mts "$out/tui.json"
python3 benchmarks/runtime/app-server-capacity.py --binary target/debug/rustx \
  --sessions 50 --history 1 --widths 1 5 20 50 --rounds 3 --read-samples 2 --output "$out/active"
python3 benchmarks/runtime/session_cost.py "$out/active" > "$out/active-summary.json"
python3 benchmarks/runtime/app-server-capacity.py --binary target/debug/rustx \
  --sessions 1 --history 32 --memory-only --hold-read --read-samples 3 --output "$out/held"
python3 benchmarks/runtime/session_cost.py "$out/held" > "$out/held-summary.json"
```

The Python driver uses a local fixture with no random choices. It pins itself
and its children to CPUs 2 and 8. The server has four Tokio workers. Each
workspace gets one named session. Names suppress automatic title requests.
The driver configures 50 resident slots, 512 external attachments, 32
connections and a one-second idle grace period. Each connection still has
its normal 32-attachment limit. Two authenticated connections split the 50
controllers. Leave these limits unchanged for comparisons.

The driver records the interval from each resume request to the first idle
notification for that Thread and runtime incarnation on the same connection.
It reports initial loads and reloads separately in `resume_to_idle_us`,
including the number of requests with no matching notification.

The held-read run keeps the initial pending-interaction page through 32
completed turns. It checks the primary and child generations, sends the
original request once, and records any expiry before a separate current
read. Neither request contains an outstanding questionnaire. Use the same
arguments with the diagnostic build and `--retention-profile` to inspect
the remaining display records.

The same run pauses an original message and a request after 7 and 31 bytes
respectively on the first turn. It resumes from the same locators after
the last turn, checks every continuation offset and compares the assembled
request with a complete trace read. The driver saves counts and positions
in `held-history.json` and excludes content from its report.

The first turn seeds history in groups of up to eight. The first read pass
opens a history window, follows the older cursor when available, requests
the first canonical block, and reads a trace page and its first detail when
present. The second pass repeats those requests. The first pass follows
seeding on a resident runtime. It does not measure a cold disk cache.

For each width the provider holds every first response at a gate. Measure
residency there. Separate the gated turns from the next two rounds, which
run without that barrier. First output means the first received content
advance or committed assistant message. Each turn waits for native settlement and an idle
thread. The driver also browses during execution, stops reading one viewer,
cancels another turn, and reloads up to eight sessions three times. It
compares the provider transcript and closed SQLite stores with the submitted
turns. Stopping one reader does not guarantee a full kernel send buffer.

```sh
cargo build --locked --workspace --bins --features issue-387-profile
python3 benchmarks/runtime/app-server-capacity.py --binary target/debug/rustx \
  --sessions 50 --history 1 --widths 1 5 20 50 --rounds 3 --read-samples 2 \
  --retention-profile --output "$out/profile"
python3 benchmarks/runtime/session_cost.py "$out/profile" > "$out/profile-summary.json"
```

Pass `--jsonl` to `session_cost.py` to reproduce the compact checked-in
records. Each line contains the run metadata, a phase, a turn distribution,
a method distribution or one failed request.

Use the feature build for attribution only. The counters cover completed
SQLite statements on instrumented file connections, writer busy callbacks,
status observer wakeups and capture jobs, status capture calls, transport
serialization attempts and the peak number of reserved or occupied slots
sampled at sends. Concurrent writes include work waiting for a reply.
The session writer and the transport have separate queues.
The baseline counted known replay allocations once per projection. The
current counters track published views, materializations and subscribers.
Neither measures the whole heap. RSS and its high-water mark come from
the kernel. A SQLite file descriptor alone cannot establish connection
ownership.

## Browser workload

Rebuild with default features after running the diagnostic workload.
The [isolated Web verification procedure](../../../.agents/skills/verify-rustx/SKILL.md)
creates one named session, completes a three-request native write, checks
all 300 rows of output, and reopens the result. The driver forks the closing
message, visits each conversation on one Web connection and reads the stored
answer after selection. A separate diagnostics connection owns no views.
The timing includes sidebar paging and Playwright action checks. After
each sample point the driver counts requests for one second with no user
actions and requests garbage collection before sampling the browser heap.
After the visit passes, each restore starts a new connection with one
selected session and a known list of saved views. The driver compares
saved identities after two one-second intervals. It writes results before
failing on lost tabs or any recorded RPC or page error.

```sh
cargo build --locked --workspace --bins
scripts=.agents/skills/verify-rustx/scripts
run=views-$(date +%s)
state="$out/state.json"
evidence="artifacts/verify-rustx/$run"
node "$scripts/launch.ts" --scenario web_large_write --run-id "$run" --state "$state"
trap 'node "$scripts/cleanup.ts" --state "$state"' EXIT
node "$scripts/doctor.ts" --state "$state"
node "$scripts/drive-chat.ts" --state "$state" --evidence-dir "$evidence"
node benchmarks/app-server/web-views.mts "$state" "$evidence/side-effects.json" "$out/web.json" 50 2 --check-retirement
```

The final argument adds a check after the baseline sequence. Omit it to
run just the two visits and restores. The extra check leaves a draft on a
fork and selects the original. It waits the server's idle grace period
before checking for one resident runtime. During that interval the browser
may refresh the Thread directory or statuses. A new connection or a body
read fails the check. Reopening the fork must show the same draft and
answer on a new runtime incarnation, with every tab still saved.

To split Web and terminal samples into the records used here, run

```sh
jq -c '{run:del(.stats,.samples,.failures)}, (.stats[] | {stats:.}), (.samples[] | {samples:.}), (.failures[] | {failures:.})' "$out/web.json" > "$out/web.jsonl"
jq -c '{run:del(.measurements)}, .measurements[]' "$out/tui.json" > "$out/terminal.jsonl"
```

The Vitest workload uses the real Web client and a simulated socket. It
varies the number of visits, injects attention and stale claims, and counts
reconnect requests. It drives the first missing questionnaire body through
the client's page and range readers. A cap of four reads per question makes
nonconvergence observable in CI. The TUI workload uses the terminal client's
protocol and session state without rendering a terminal.

## Reading the results

Percentiles use the observed value at rank `ceil(n * p)`. A single run on
a developer machine cannot establish a service-level guarantee. Each phase
reports process totals. Subtract adjacent readings for interval costs.
Compare views at fixed active work and active work at fixed view count.
RPC byte counts cover JSON payloads. The notification column counts frames
separately. RPC errors retain the native kind and the method, connection
and phase. An expiry alone does not identify its cause.

| Observation | Evidence needed |
| --- | --- |
| Display eviction | Same attachment, same underlying object, displaced display revision and successful current read |
| Domain change | Changed object or collection generation in the owning store |
| Route replacement | New registration, target or runtime incarnation |
| Revocation | Permission lost for the same live identity |
| Deletion | Removed session, branch or pending object |
| Storage failure | Unavailable or damaged backing source with authority intact |

The user reports did not include request traces. Keep failures without
enough evidence unclassified. The comparisons use Pi Durable's
[transcript](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/transcript.ts#L43)
for immutable history and explicit gaps, Roam's
[session interface](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/docs/sessions.md#L307)
for earlier pages, and the Codex
[running thread test](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/tests/suite/v2/thread_resume.rs#L5871)
for rejoining live work.
