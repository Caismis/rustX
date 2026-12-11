# MCP startup and task benchmark

The benchmark drives the shipped App Server over authenticated WebSocket, uses its paired local Execution Client to register a Workspace, and observes native Attempt settlement. The provider and two HTTP MCP sources are controlled loopback fixtures. Source definitions live in the fixture User configuration, where the native transport permits loopback. Source selection is Workspace-authored. Each trial uses a new HOME, runtime root, Workspace, and provider/MCP listener. The process restart within a trial retains that root and Workspace.

Build the Server and its actual companions from each checkout. The committed baseline used these locked debug builds in a detached base checkout:

```sh
cargo build --locked --all-features --bins
cargo build --locked --all-features -p rustx-execution-client --bin rustx-execution-client
cargo build --locked --all-features -p rustx-process-supervisor --bins
```

For the integrated revision, also build the shipped Code Mode worker beside the Server:

```sh
cargo build --locked --all-features -p rustx-code-mode-worker --bin rustx-code-mode-worker
```

Use the same Cargo profile and feature flags on both sides. The runner reads the App Server protocol version from each specified source checkout, records the checkout SHA and dirty status, and hashes both the supplied binary and its companions. Keep the binaries paired with the source that built them.

Run with Python 3.11 or later and `websockets` installed. The committed baseline uses Python 3.12 and `websockets` 10.4.

```sh
python3 benchmarks/mcp/run.py \
  --base-source /path/to/detached-base --base /path/to/detached-base/target/debug/rustx \
  --new-source /path/to/final-checkout --new /path/to/final-checkout/target/debug/rustx \
  --samples 5 --output /tmp/mcp-comparison.json
```

Omit `--new` for a base-only run. With both binaries, each repetition runs base Direct, new Direct, then new Code Mode. Run on one host after compilation and record the host load. Use `--catalog-tools 64` for a second catalog width. `--profile` records the build flags the operator used. Failed trials retain raw evidence, are excluded from latency quantiles, and make the command exit nonzero. Native operations, fixture socket requests, trial execution and teardown each have deadlines. The runner never retries a business call.

## Workloads

| Phase | Timed authority and workload |
| --- | --- |
| `cold-small` | First Conversation in a new Server process, then a single small lookup. |
| `warm-small` | New Conversation with the same Workspace and MCP sources in the same Server. |
| `reload-small` | Detach from `warm-small`, observe eviction in native diagnostics, resume the same Conversation with a different incarnation, then repeat the small lookup. The eviction wait is recorded separately. |
| `warm-serial` | Fresh same-process Conversation with three dependent business calls. Each next key comes from the previous result. |
| `warm-parallel` | Fresh same-process Conversation with four independent calls and a filter over four roughly 12.8 kB JSON results. The selected record is at the end of each response. The fixture serves each lookup with 25 ms of controlled delay so peer-observed overlap can be measured. |
| `restart-small` | Stop and reap the first Server, start a new one on the same runtime root, confirm the Conversation has no resident incarnation, resume it and perform the small lookup. |
| `cold-unused`, `cold-sources`, `cold-api` | Code Mode only. Use a fresh Server to check a turn without tool use, a `sources()` call, and the first `api()` lookup of the actual business schema. Each uses a new Conversation. |

Direct exercises ordinary model-visible tool calls. Code Mode uses the model-visible wrapper and the actual worker APIs. Both modes feed the business observations through the provider and independently check the computed answers. Correctness checks also require model schemas, native completed Attempts, physical business counts, serial dependency order, complete Direct cold pagination, and zero unrelated MCP traffic in the Code Mode workload. The generated catalog has one business tool plus unused declarations. The second source is authorized and has its own endpoint but serves no business calls.

## Reading the evidence

`marks_ns` and `wire_events` are raw monotonic samples. `phase_to_settle` includes creation or resume, subscription, model traffic, tools, and native settlement. `send_to_settle` begins at the input RPC. Server spawn, listener, initialize and graceful exit are reported separately. The first-model mark is recorded after the fixture has accepted and decoded the HTTP request. The first-chunk mark is taken at the start of writing the first deterministic SSE chunk, which is a tool-call delta for tool-bearing requests. The first text chunk is reported separately. These measurements describe the controlled provider, whose chunks have no real model inference or tokenization.

The JSON includes per-request tool names and serialized schema bytes, provider-visible result bytes, physical MCP method counts, catalog cursors, returned structured bytes, and the largest observed overlap of requests between peer receipt and response preparation. Repeated tool-result messages in later model requests are counted in the raw request where they occur. P50 is the median across successful trials and P95 uses nearest rank. At five repetitions, P95 is the maximum of the five. Endpoints and provider logic are local, so this measures the native product path under a fixed workload, with no external model or remote-network latency.

On Linux the process snapshots record ready and pre-shutdown process trees and each observed process's RSS and lifetime high-water RSS. They can miss short-lived workers. Executable bytes are on-disk debug binary sizes. The harness does not derive machine or Context initialization counts from PIDs, tokens from JSON byte length, or Store hits from a lack of remote traffic. Exact Store bytes and hits, worker spawn/reap and VM-heap measurements, IPC occupancy, machine/Context initialization counters, internal stage timings, and release bundle costs need their respective diagnostic owners or dedicated instrumentation. Browser pagination and fault/cancellation coverage belong to separate native or browser contract verification. The final integrated binaries are required to validate the new policies, worker API and cross-revision timing.

## Captured base

The [raw baseline](base-7f44a687d.json) contains five Direct repetitions from clean detached `7f44a687daeb417993d05e4a922240d6c5f301a4`. All 30 measured Attempts completed and all fixture work checks passed. The unoptimized builds ran on a shared 32-CPU Linux host with concurrent compilation and a one-minute load average of 13.74–14.25 immediately before trials. The samples give a baseline for this build and fixture. The runtime limiter and release performance remain unmeasured.

| Phase | Phase to settlement P50 / P95 (ms) | Range (ms) | MCP initializes / list pages | Business calls / model requests |
| --- | ---: | ---: | ---: | ---: |
| `cold-small` | 524 / 981 | 505–981 | 2 / 3 | 1 / 2 |
| `warm-small` | 583 / 938 | 271–938 | 2 / 3 | 1 / 2 |
| `reload-small` | 295 / 1,444 | 257–1,444 | 1 / 2 | 1 / 2 |
| `warm-serial` | 911 / 3,526 | 405–3,526 | 2 / 3 | 3 / 4 |
| `warm-parallel` | 903 / 4,315 | 452–4,315 | 2 / 3 | 4 / 2 |
| `restart-small` | 597 / 1,640 | 546–1,640 | 2 / 3 | 1 / 2 |

Each first model request exposed 17 tools in 15,590 serialized schema bytes. On reload, one source generated fresh discovery and the unused source generated no observed MCP request. Each parallel Attempt had four overlapping business requests, 51,276 structured response bytes at the MCP peer, and four provider-visible results that produced `[84,85,86,87]`.
