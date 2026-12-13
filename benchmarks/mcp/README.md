# MCP startup and task benchmark

The [§14 comparison](REPORT.md) measures detached base `17f4e494f` and integrated product `c09d7d645`. The benchmark drives the App Server over authenticated WebSocket, uses its paired local Execution Client to register a Workspace, and observes native Attempt settlement. The provider and two HTTP MCP sources are controlled loopback fixtures. Source definitions live in the fixture User configuration, where the native transport permits loopback. Source selection is Workspace-authored. Each trial uses a new HOME, runtime root, Workspace, and provider/MCP listener. The process restart within a trial retains that root and Workspace.

Build serially before starting any measurements. The comparison uses the same pinned Rust toolchain, dev profile and `--all-features` on both sides. Copy each binary set out of the shared Cargo target before building the other revision.

```sh
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 RUST_TEST_THREADS=1
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
new_source="$PWD"
base_source=/path/to/detached-base
bench_root=$(mktemp -d)
export CARGO_TARGET_DIR="$new_source/target"
mkdir "$bench_root/new" "$bench_root/base"

cargo +1.100.0 build --locked --all-features --bins \
  -p rustx -p rustx-execution-client -p rustx-process-supervisor -p rustx-code-mode-worker
cp "$CARGO_TARGET_DIR"/debug/{rustx,workflow-renderer,rustx-execution-client,interactive-supervisor,bash-supervisor,rustx-code-mode-worker} "$bench_root/new/"
(
  cd "$base_source"
  cargo +1.100.0 build --locked --all-features --bins \
    -p rustx -p rustx-execution-client -p rustx-process-supervisor
)
cp "$CARGO_TARGET_DIR"/debug/{rustx,workflow-renderer,rustx-execution-client,interactive-supervisor,bash-supervisor} "$bench_root/base/"
```

The runner reads the App Server protocol version from each source checkout and hashes the server, companions, lockfile, and benchmark code. It also records the checkout SHA, dirty paths, declared build flags and measurement toolchain. Keep the binaries paired with the checkouts that built them.

Run with Python 3.11 or later and `websockets` installed. The comparison uses Python 3.12.3 and `websockets` 10.4. Run on one host with compilation complete.

```sh
for width in 16 64; do
  python3 benchmarks/mcp/run.py \
    --base-source "$base_source" --base "$bench_root/base/rustx" \
    --new-source "$new_source" --new "$bench_root/new/rustx" \
    --samples 5 --catalog-tools "$width" --output "$bench_root/comparison-$width.json"
done
```

Omit `--new` for a base-only run. The three variants run serially in rotating order. Load is recorded before and after each trial. Failed trials retain their phase and raw evidence, are excluded from latency quantiles, and make the command exit nonzero. Native operations, fixture socket requests, trial execution and teardown each have deadlines. The runner never retries a business call.

Run the catalog and worker diagnostics separately so the tracer and process sampler cannot affect the comparison timings.

```sh
python3 benchmarks/mcp/catalog_probe.py \
  --source "$new_source" --binary "$bench_root/new/rustx" --output "$bench_root/catalog-probe.json"
python3 benchmarks/mcp/process_profile.py \
  --base-source "$base_source" --base "$bench_root/base/rustx" \
  --new-source "$new_source" --new "$bench_root/new/rustx" \
  --trace-processes "$bench_root/process-traces" --output "$bench_root/process-profile.json"
```

## Workloads

| Phase | Timed authority and workload |
| --- | --- |
| `cold-small` | First Conversation in a new Server process, then a single small lookup. |
| `warm-small` | New Conversation with the same Workspace and MCP sources in the same Server. |
| `reload-small` | Detach from `warm-small`, observe eviction in native diagnostics, resume the same Conversation with a different incarnation, then repeat the small lookup. The eviction wait is recorded separately. |
| `warm-serial` | Fresh same-process Conversation with three dependent business calls. Each next key comes from the previous result. |
| `warm-parallel` | Fresh same-process Conversation with four independent calls and a filter over four roughly 12.8 kB JSON results. The selected record is at the end of each response. The fixture serves each lookup with 25 ms of controlled delay so peer-observed overlap can be measured. |
| `restart-small` | Stop and reap the first Server, start a new one on the same runtime root, confirm the Conversation has no resident incarnation, resume it and perform the small lookup. |
| `cold-unused`, `cold-sources`, `cold-api` | Code Mode only. Use a separate Server process and Conversation for each check. Run a turn without tool use, an `api()` overview of pending namespaces, and the first `api("mcp__fixture__lookup")` lookup of the business signature. |

Direct exercises ordinary model-visible tool calls. Code Mode uses the model-visible wrapper and the actual worker APIs. Both modes feed the business observations through the provider and independently check the computed answers. Correctness checks also require model schemas, native completed Attempts, physical business counts, serial dependency order, complete Direct cold pagination, and zero unrelated MCP traffic in the Code Mode workload. The generated catalog has one business tool plus unused declarations. The second source is authorized and has its own endpoint but serves no business calls.

## Reading the evidence

`marks_ns` and `wire_events` are raw monotonic samples. `phase_to_settle` includes creation or resume, subscription, model traffic, tools, and native settlement. `send_to_settle` begins at the input RPC. Server spawn, listener, initialize and graceful exit are reported separately. The first-model mark is recorded after the fixture has accepted and decoded the HTTP request. The first-chunk mark is taken at the start of writing the first deterministic SSE chunk, which is a tool-call delta for tool-bearing requests. The first text chunk is reported separately. These measurements describe the controlled provider, whose chunks have no real model inference or tokenization.

The JSON includes per-request tool names and serialized schema bytes, provider-visible result bytes, physical MCP method counts, catalog cursors, returned structured bytes, and the largest observed overlap of requests between peer receipt and response preparation. Repeated tool-result messages in later model requests are counted in the raw request where they occur. P50 is the median across successful trials and P95 uses nearest rank. At five repetitions, P95 is the maximum of the five. Endpoints and provider logic are local, so this measures the native product path under a fixed workload, with no external model or remote-network latency.

On Linux the process snapshots record ready and pre-shutdown process trees and each observed process's RSS and lifetime high-water RSS. The separate process diagnostic traces worker exec, exit and reap and samples `/proc` for worker RSS. Samples can miss a worker's final high-water mark. Executable bytes are on-disk dev binary sizes. Byte-derived token estimates use `ceil(bytes / 4)` over compact provider-wire JSON, following the shape of the runtime's fallback formula. The fixture supplies no real tokenizer or provider usage. For the remaining instrumentation boundaries, see the [comparison](REPORT.md).

## Historical baseline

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
