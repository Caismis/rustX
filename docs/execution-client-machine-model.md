# Machine-level Execution Client

Status: Accepted. The implementation base is `85907bb0e1c22a20715ab0046657ee11aea8c8f9` on `feat/machine-client-workspaces`. See [Execution Protocol and Binding Arbitration](execution-protocol.md).

## Goal

The Web workspace picker opens at the target Client's HOME and can browse to any directory the Client can access. Selecting a directory registers a workspace that can be used immediately, including before a Session exists. Workspace settings live in its `rustx.toml`, and skill, MCP, and other workspace resources live under its `.agents` directory.

## Ownership

- The **Client** owns the physical filesystem and process execution for an environment. Startup reports its identity, default cwd, explicit HOME, platform roots, capabilities, and the User resource root. Management file requests carry absolute paths in the Client's namespace. The data and control lanes remain paired.
- The **Server** owns machine connections, workspace registration, configuration and resource interpretation, Session admission, and settlement. It identifies registrations by environment and directory identity, and routes all physical workspace I/O through the Client. Registration records are Server state. Authored settings stay in the workspace.
- The **Host** mediates the Web UI and presents Server state. It uses Client directory results when presenting paths, errors, and workspace actions. Existing Host-local facilities outside workspace registration and execution retain their own contracts.
- A **Session** binds to a workspace and owns one active execution context at a time. cwd, environment, stdio MCP, Python, processes, output, tickets, and cancellation belong to that context. Two Sessions can share a machine connection and retain independent execution state. The control lane must remain reachable while data delivery is backpressured.

Connection authentication, tool permissions, approvals, framing bounds, and existing operation settlement continue to apply. Directory registration uses an OS identity check and context creation rechecks the registered root where needed. Browse requests perform ordinary directory I/O.

## Wire revision

Execution Protocol v25 uses `/execution/v11`. Running process replies carry cumulative stdout and stderr byte counts before retention limits. The Server timestamps observed changes with its own clock so clock skew between machines cannot create silence. Process deadlines and delegated request budgets use seconds with millisecond precision. The Client also supports event-driven workspace configuration watches (`ConfigWatchRequest::{Sync, Drain}` with explicit `coverage_lost` repair signaling, `ControlPoll.ready_watches`, and `ControlRequest::CancelConfigWatch`) alongside streamed edit batches, Client-owned search results, pending Process cancellation, and identity storage failures. The Workspace Product Host subprotocol uses `rustx.product-host.workspace-picker.v3`. Bootstrap and Hello identify the machine pair. The `OpenContext` request adds the Session identity and workspace directory to that pair. Older wire revisions are refused. The Client CLI accepts the machine bootstrap file without a workspace path. The Server discards obsolete registry rows containing `root` or `folder.root`.

Server workspace registrations retain the Client environment ID, canonical path and directory identity. The App Server opens a management context on demand and reuses it for settings, Skills, and MCP observations. The Client resolves workspace `AGENTS.md` and watches the contained instruction paths used by configuration capture. Automatic configuration repair keeps its private backup on the Server and publishes the candidate in the Client with a source revision check. Automatic HTTP and stdio MCP discovery both belong to the admitted Session. Stdio MCP starts in the Session context.

Each directory browse scans once and counts all matching hidden folders. The Client returns up to 1,000 entries total, with sorted visible matches first and sorted hidden matches filling the remaining slots. If the encoded reply is too large, the Client shortens the hidden prefix first. The byte limit reserves room for the Product Host response envelope. The Client reports truncation and filters the full scan. One paired Client serves local and remote directory requests. Registration requires no Session. Disconnect closes dispatch on the affected pair and preserves registration. A pending removal stays visible for retry and requires physical settlement before the registration is released. Mutation outcomes require a receipt or are reported as uncertain.

Conditional writes accept payloads up to 16 MiB for Workspace resource writes. The Client retains planned payloads in memory until the commit grant. Each context can reserve up to 16 MiB and the machine pair can reserve up to 64 MiB across all contexts, so one full-size ticket leaves capacity for three others.

The Server keeps upload correlation and receipts in the Session catalog. The Session context materializes the files under the Client workspace’s `.agents/uploads` directory before the Server marks an upload ready. A fork reissues receipts for the retained references without calling the Client. Only deletion of the last owner schedules `RemoveUploadBatch` against the captured environment and physical workspace identity. The Client can settle this work after unregistration.

## Observation method

Use the real Execution Client binary under one build profile. Measure a 20-level navigation with a reused process and per-request startup, including a baseline using v12 admission. Run sorted directory candidates on real and generated directories. Collect scan, match, and return counts, wall times, peak RSS, and encoded frame bytes. Compare path resolution and inode work with the same RPC and fixture. Report P50 and P99 from repeated samples and identify which transport each timing includes.

Check distinct A/B file targets and HOME independently of the User resource root. Shared execution and control settlement require two live Session contexts on one paired Client. The remote correctness check requires the actual Web entry point, an isolated Client filesystem, and a Server-side path decoy. Record any unavailable observations explicitly.

## Production benchmark

Run the current directory implementation through the real Client binary and
an authenticated Unix data/control pair. The driver reports per-request timings
and the returned count and truncation flag for each directory.

```sh
python3 -B benchmarks/app-server/machine_client.py /usr/lib /proc --samples 120
```

On the Phase E Linux host, 120 warmed RPCs per directory gave a median/P99 of
0.585/0.653 ms for `/usr/lib` (140 entries) and 6.079/7.336 ms for `/proc`
(1,000 entries, truncated). The test-profile harness and Client used the
production pair. The times include the request, response and decode on the
same host. They exclude process startup, WebSocket transport and browser work.

## Phase A reproduction

The baseline uses the existing bootstrap test fixture to run v12 with its real
Client, authenticated Unix data/control pair, metadata lookup, and revision-
checked directory page. It uses the same small 20-level fixture and compares
one pair for all levels with reserve, spawn, browse, revoke, and reap for each
level. The prototype used the same physical Client executable and production
record codec over private stdio. Startup reported HOME, cwd, roots, and file
capabilities before any request. The `test-support` feature exposed the stdio
harness in that checkout. The v12 and prototype measurements include their
respective transports and have different teardown paths. Neither measures
browser rendering or a WebSocket hop.

From the repository root at `da5d9efe3`, with the real `web-console/node_modules` installed
and the Debian-based `postgres:16` image cached locally:

```sh
export RUSTX_MACHINE_BASELINE_OUT="$(mktemp /var/tmp/rustx-machine-v12.XXXXXX.json)"
cargo test -p rustx-execution-client --all-features --locked --test bootstrap \
  machine_picker_v12_baseline -- --ignored --nocapture
python3 -B benchmarks/app-server/machine_client.py \
  --binary target/debug/rustx-execution-client \
  --baseline "$RUSTX_MACHINE_BASELINE_OUT" \
  --out benchmarks/app-server/machine-client-phase-a.json \
  --container-image postgres:16
```

E1 records 12 runs of 20 directory requests per mode. Start count is per run.
First layer and accumulated navigation time report medians over the 12 runs.
The later-layer percentiles use 228 observations per mode. Accumulated time
includes final reap, or one reap per layer in fresh mode, and excludes the
RSS sampling overhead. RSS and high-water marks are for the Client only.
E2 uses a fresh process per directory/candidate and 120 warmed RPCs in that
process. Every candidate scans the whole directory and returns one sorted
frame. The first-frame time ends when the caller reads the payload. Total
RPC time includes decoding in the caller. E3 uses 200 warmed RPCs per variant
and fixture, rotating variant order on the same process. `path_ns` measures
only path validation and the optional physical checks inside the Client.

## Observations

The measured source was `9028854dfc2fdce1d7d197667832567ee57e3791`.
The test-profile Client binary SHA-256 was
`84bb4df2bd59082b96b8338fd6d335a0b02a4fd55181494fc8fdb2d6b7687bde`.
The run used Linux 7.0.0-43-generic, x86-64, glibc 2.39, an Intel Core
i9-14900K, ext4, rustc 1.100.0, and Python 3.12.3. The real package tree
was `web-console/node_modules`. The three container processes used the local
`postgres:16` image (`sha256:80f4c7a5e91618546dce5b4fe60cf03b14c0f9efa7e40157278d122772ced8d2`)
with networking disabled. See the [raw samples](../benchmarks/app-server/machine-client-phase-a.json).

### E1. Connection reuse

| Mode | Starts per run | First layer P50, ms | Later layers P50 / P99, ms | Navigation through settlement P50, ms | Resident P50 / peak, KiB |
|---|---:|---:|---:|---:|---:|
| v12 paired UDS, fresh | 20 | 9.287 | 9.659 / 17.623 | 2242.133 | 29708 / 30320 |
| v12 paired UDS, reused | 1 | 9.075 | 0.925 / 2.874 | 110.806 | 29570 / 30268 |
| Prototype stdio, fresh | 20 | 5.086 | 3.844 / 8.379 | 120.889 | 22668 / 23500 |
| Prototype stdio, reused | 1 | 6.161 | 0.140 / 0.431 | 10.205 | 22752 / 23096 |

The measured fresh v12 navigation took a median 112.1 ms per layer through
settlement. The provided historical observation was 132–165 ms per layer.
The v12 measurement here covers the Client probe and teardown and excludes
the historical Web path's application hops. Fresh mode is an experimental
control. The prototype startup numbers use stdio without pair admission.

### E2. Directory enumeration

The counts, bytes, and whole-process high-water marks are from one sample
per case. `/proc` can gain or lose entries between requests. Timings are
P50/P99 for each case's 120 RPCs, in milliseconds.

| Case and candidate | Scanned / matched / returned | First frame | Total RPC | Bytes | Peak KiB |
|---|---:|---:|---:|---:|---:|
| `/usr/lib`, batched | 153 / 140 / 140 | 0.323 / 0.448 | 0.357 / 0.482 | 7584 | 23420 |
| `node_modules`, batched | 91 / 88 / 88 | 0.364 / 0.513 | 0.397 / 0.548 | 5105 | 23112 |
| `/proc`, batched | 1543 / 1494 / 1000 | 3.227 / 4.744 | 3.468 / 5.041 | 49153 | 23020 |
| 1000, batched | 1000 / 1000 / 1000 | 1.961 / 2.372 | 2.176 / 2.581 | 52281 | 22656 |
| 1001, batched | 1001 / 1001 / 1000 | 2.036 / 2.355 | 2.264 / 2.577 | 52280 | 22944 |
| 4096, batched | 4096 / 4096 / 1000 | 3.427 / 4.761 | 3.662 / 5.095 | 52281 | 22936 |
| 4097, heap capped at 1000 | 4097 / 4097 / 1000 | 3.505 / 3.941 | 3.744 / 4.187 | 52281 | 23664 |
| 4097, heap capped at 4096 | 4097 / 4097 / 4096 | 9.093 / 11.889 | 10.035 / 13.107 | 213273 | 22904 |
| 4097, batched | 4097 / 4097 / 1000 | 3.384 / 3.644 | 3.612 / 3.883 | 52281 | 21936 |
| 4097 with late match, batched | 4097 / 1 / 1 | 1.009 / 1.477 | 1.026 / 1.490 | 331 | 22888 |
| Hidden and links, batched | 6 / 3 / 3 | 0.111 / 0.275 | 0.124 / 0.296 | 418 | 22944 |
| Long escaped names, batched | 1000 / 1000 / 500 | 20.177 / 22.619 | 21.262 / 23.912 | 774287 | 24068 |

The E2 prototype partitioned at 2,000 candidates across all matches, kept the
first 1,000 names, and sorted that prefix. Both 1,000-entry candidates found
the filter match beyond the display cap.
Batched selection lowered total RPC P50 and P99 at 1,001, 4,096, and 4,097
entries while fitting the same response size as the 1,000-entry heap.
A 4,096-entry reply was about 4.1 times as large on the widest fixture.
Whole-process RSS includes the Client runtime and varied between runs, so
use the retained-entry bound for capacity decisions. The prototype halved
its sorted prefix when encoding first exceeded the 1 MiB frame bound.

The Client now scans all matches and selects visible and hidden prefixes
independently. Sorted visible names fill the shared 1,000-entry allowance
first, and sorted hidden names fill the remaining slots. The listing retains
the full hidden count and reports truncation at the entry or encoded-byte
limit.

### E3. Additional path checks

Each cell is P50/P99 in microseconds, with 200 observations. The linked small
fixture returned three directories. The second fixture scanned 4,097 and
returned 1,000 entries. These measurements hold the enumeration strategy
constant at the 1,000-entry heap to isolate the path work.

| Checks | Link path stage | Link full RPC | 4097 path stage | 4097 full RPC |
|---|---:|---:|---:|---:|
| Absolute-path validation | 0.36 / 1.57 | 36.49 / 140.01 | 1.79 / 4.17 | 3785.95 / 4765.14 |
| With canonicalization | 3.21 / 11.06 | 39.57 / 136.53 | 6.08 / 11.05 | 3765.66 / 4756.50 |
| With root inode check | 1.34 / 9.19 | 40.97 / 151.75 | 6.34 / 13.92 | 3774.31 / 4921.91 |
| With both | 4.05 / 13.95 | 43.18 / 135.30 | 8.32 / 15.57 | 3771.10 / 4774.27 |

Both fixtures rejected an intentionally stale inode. The combined checks
added 3.69 µs and 6.53 µs to median Client path processing, with the 4,097-entry
RPC dominated by scanning and serialization. Validate the absolute request
path and use the OS directory operation for ordinary browsing. Keep directory
identity work at registration and execution context establishment or recovery.

### E4. Context ownership and bounded output

The production paired transport ran five machine contract tests on Linux. Two
Session contexts shared the same control pair and received their own cwd and
environment. The same operation ID and write ticket were used in both contexts.
A cross-context commit and stdin write were refused. Cancelling A's ticket and
running process left B able to publish its write, receive stdin, and exit zero.
Cancelling a registered operation before START left its sentinel absent.
Closing A invalidated its handles while B's settled result remained available.

In the slow-consumer test, A produced 8 MiB and held at a stdin barrier while
its output remained unread. B browsed its own directory and cancelled its
running process on the same pair. A then exited zero and reported all 8 MiB
with truncation, retaining exactly the configured 1 KiB. The machine contract
also exercises the directory entry and encoded frame limits and an out-of-prefix
filter. These are functional bounds, with no production RSS estimate.

### E5. Isolated Web flow

The extracted Linux x86-64 version 0.1.0 archives (`rustx`, `rustx-server`
and `rustx-client`) completed the fresh, isolated remote, local, and resumed
flows using the production launcher and browser carrier. The fresh and remote
flows started at Client HOME, created and registered a directory, wrote
Workspace settings before any Session, and ran Read, Bash and Write in the
resulting Session. The Skills view then read the Client's Workspace Skill. In
the isolated bubblewrap case, the Client-only directory was invisible to the
Server and the Server's same-path configuration decoy stayed byte-for-byte
unchanged. After the Client stopped, the browser issued one mkdir request,
displayed the unavailable state, and created nothing in either filesystem.

### E6. HOME semantics

Four prototype scenarios passed on Linux. A relocated HOME and its symlink alias
retained their own requested spelling while the resource directory lived
elsewhere. With HOME absent, container UID 0 returned `/root` and UID 65534
returned `/nonexistent`, matching the account homes.
