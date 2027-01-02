# Local conversation benchmark

Use Linux, Python 3.12 with websockets and assertions enabled, Node 26.15.1
and release rustX binaries beside their execution client, code mode worker,
bash-supervisor and interactive-supervisor.
Prepare a clean Pi checkout at `d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb`
with `npm ci --ignore-scripts`, `npm run hydrate:model-data` and
`npm run build:offline`. The driver loads source exports and built pi-ai.

From the repository root set PI to that checkout, BASE to #782's executable,
CANDIDATE to its replacement and OUT to a fresh results directory on the
filesystem to measure. Run on a quiet host without builds in parallel.

```sh
d=benchmarks/runtime/pi-comparison
compare_conversations() {
    python3 "$d/run.py" --pi "$PI" --side "baseline=$BASE@108" \
        --side "candidate=$CANDIDATE@109" "$@"
}
compare_conversations --turns 20 --turns 64 --runs 10 --out "$OUT/normal"
compare_conversations --fault --turns 20 --runs 10 --out "$OUT/retry"
for trial in normal retry; do
    python3 "$d/controls.py" "$OUT/$trial"
    python3 "$d/summarize.py" "$OUT/$trial" > "$OUT/$trial/summary.json"
done
```

Omit individual sides as needed. The protocol suffix defaults to 108.
Each round visits sizes in argument order, and at each size visits binaries
in argument order followed by Durable and Roam. Odd zero-based rounds
reverse both orders. Each sample has a fresh workspace, process, session
store and loopback HTTP server. A failed sample stays in samples.jsonl.
The run continues and exits nonzero on any failure. Inspect failed rows and
stderr. The directory report rejects incomplete, reordered or failed data.
Controls corrupt copies of real rows and exercise invalid provider inputs.
Earlier samples can still be summarized via stdin, without schedule checks.

## Useful work and correctness

Each side submits N serial indexed prompts. The deterministic chat
completions server checks the ordered question and answer markers and
roles on every request, allowing host instructions and envelopes. It
streams short indexed answers via SSE, closing each connection. Turn two
requires a real read of note.txt with matching arguments, call ID and
result. The retry case returns one HTTP 503 after receiving that result.
The next dispatch must replay the result. Linux inotify must record one
access to the fixture across the entire sample. Adjacent identical events
can coalesce, so this detects separate reads with fresh opens but cannot
count all read syscalls. The expected request count is N + 1 normally and
N + 2 with the fault. The third turn delays the response by 50 ms. These
checks cover transient provider failure and a live wait. They give no
evidence about crash recovery, unsafe effects or pending human decisions.

* rustX starts at WebSocket turn/start and finishes when the driver sees
  the subscribed turn settle. Reopen times thread/resume on a restarted,
  already initialized App Server. History uses session/history. Fork
  creates a new session through thread/fork after the latest response.
* Durable uses Harness on Node SQLite. Roam uses its harness worker facet
  through harnessWorld with fixture settings, a real read tool and
  NodeExecutionEnv. Submission is in-process through completion and idle.
  Reopen opens the store and root in the existing Node process, including
  a new test world for Roam. History uses conversation entries and Roam's
  viewMapper where applicable. Both fork an ownerless conversation in the
  same store.

History reads request the latest 32 entries. Outside the timed operations
the driver checks all N question and answer pairs in the reopened parent
and fork. The rustX builds share the same observer workload. Pi has
different transport, tool sets, store, observer and fork semantics. Report
Pi as measured application paths only. These data cannot rank isolated
kernels or predict UI paint, concurrent throughput or deep-history edits.

## Measurement boundaries

Linux monotonic clocks align Python and Node. Admission ends when submission
returns an ID or handle. Arrival runs from submission start until the
provider reads the full first request. Admission can overlap arrival.
Service covers body hashing, parsing, validation, the injected delay and
response construction. The provider records readiness just before writing.
A peer can finish processing the reply before the sender resumes after
`drain()`. Tail runs from final response readiness to observed settlement.
Tool and retry gaps run from response readiness to the next request arrival.
These intervals include transport and scheduling.
Request and response sizes count HTTP bodies. Warm statistics exclude the
first three turns. Excluding service subtracts only that turn's provider
service, retaining transport, scheduling and client overhead. Serial rate
uses warm turn time only. Last-four latency samples the deepest prompts.

For rustX, five pre-loop WebSocket ping round trips give transport context.
Subtracting them would miss RPC serialization and observer work. RPC byte
counts cover payloads including setup, notifications, reopen and full
verification. Observed output times the first view containing the indexed answer in
live text, the transcript or an assistant message whose descriptor cursor
exceeds the transcript frontier, as in the TUI. This excludes tool proposals. Missing warm observations
are counted and suppress that latency metric for incomplete groups.

Loop CPU measures the serving process across all N turns. Whole-process
CPU sums the two rustX App Server snapshots before client close or uses
Node through teardown. Peak RSS takes the maximum in KiB. These include
startup and verification but exclude companions and Python. Logical SQLite
bytes include existing WAL and shared memory after reopened history and
before fork. rustX covers the runtime root and Pi the conversation store.
Checkpoint policy and host state differ. This snapshot cannot measure
cumulative writes or SQLite VM work.

## Reading the report

metadata.json records the command, environment and file hashes. Keep it
with samples.jsonl. Levels give median and range of process observations.
Paired gives candidate divided by baseline by round. Growth divides each
larger size by the smallest within each side and round. Report the median
of paired ratios with a percentile 95% interval from 10,000 paired-round
resamples (seed 782) at ten or more rounds. Zero denominators retain
absolute pairs. Repeated turns in one process do not add independent samples.

If an interval straddles the decision threshold for a prespecified metric,
extend the same complete campaign on the same machine and rerun controls
and summary. For example, use
`compare_conversations --turns 20 --turns 64 --runs 30 --extend --out "$OUT/normal"`.
An unresolved interval remains inconclusive. Interpret growth together
with request bytes because every prompt replays increasing history.
