# rustX test architecture

For executable and asset checks against extracted release archives, see
[Verifying extracted packages](../docs/installation.md#verifying-extracted-packages).
The installed replay uses this workspace's existing process test harness.

rustX tests are organized by the runtime layer that **owns the invariant**
under test, never by the issue or milestone that introduced them. Every
important architectural invariant has exactly one authoritative owner suite;
other suites may prove that the invariant crosses their boundary, but they
do not re-prove the lower-layer state machine.

## Two axes: semantic class × compilation placement

These are independent dimensions and must not be conflated.

**Semantic test class** — what kind of invariant is being proven:

1. **Unit test** — local behavior owned by one source module. A unit test
   of a boundary-owning module exercises that module's own primitive (the
   bash tool's unit tests spawn bash; the uv backend's run real uv builds);
   it is still a unit test — the conformance *suites* below are the
   cross-module proofs where the boundary itself is the contract.
2. **Deterministic contract test** — cross-module runtime contracts driven
   by scripted models/tools, manual clocks, explicit
   channels/barriers/watches, and deterministic `#[cfg(test)]` hooks. No
   real process is spawned or killed, no real stdio/IPC is crossed, and no
   filesystem/process/platform semantic is the invariant under test.
3. **Boundary conformance test** — the invariant *is* a real
   operating-system or runtime boundary: process spawn/death (SIGKILL),
   child-process supervision, real stdio/IPC to a spawned fixture server,
   shell background execution, SQLite durability/recovery over real files,
   the external provider emulator.
4. **Opt-in live provider test** — real credentialed provider smoke tests,
   always `#[ignore]`d. Never correctness authority for generic runtime
   semantics.

Some libtest functions are not ordinary correctness coverage, and are never
counted as such:

- **Measurement** — `#[ignore]`d instrumented runs
  (`issue419_measure_native_cold_load`,
  `stage_profile_real_create_pipeline`,
  `measure_native_request_index_complete_300_turn_source`) and the Web
  `pnpm test:issue-420-performance` counters. They record numbers for an
  issue report, assert no timing threshold and run only explicitly.
  Run the native request-index comparison with
  `CARGO_INCREMENTAL=0 cargo test --lib --all-features measure_native_request_index_complete_300_turn_source -- --ignored --nocapture`.
  The separate `t08_t15_t20_layout_construction_buffers_tokens_and_scopes_preview_reader`
  unit test proves exact preview bytes and bounded construction-write / scoped
  reader counts; its correctness result does not depend on elapsed time.
  The [tool acceptance index](../docs/tool-acceptance.md) links each scenario
  to its tests and explains how to repeat the catalog, Client transfer and
  worker memory measurements. The Linux `measure_worker_output` test uses
  the real IPC decoder and checks every character before recording frame sizes.
  The ignored `measure_native_scheduler_reconciliation` records native historical
  store measurements. Its explicit `RUSTX_SCHEDULER_BENCH_RELEASE_GATE` mode also
  checks predeclared supported-host resource/latency budgets; ordinary correctness
  lanes never select it.
- **Fixture generator** — `#[ignore]`d `regenerate_committed_fixture_corpus`
  rewrites a committed corpus; the `generate_schemas` and
  `generate_app_server_protocol` examples regenerate checked-in artifacts
  (the latter is the App Server protocol lane's drift check).
- **Fixture child entry point** — an ignored `#[test]` that a parent test
  re-executes as its child process (for example `child_process_entry`,
  `staged_rollback_wire_child`, `deletion_process_child`, and the lane
  checker's `real_cargo_discovery_child`). The parent selects the entry with
  `--exact --ignored` and supplies its fixture environment. Only the parent
  counts as correctness coverage.
- **Lexical source convention** — a test that checks the spelling of
  production source text. Rust cannot restrict imports between modules of
  one crate, so these name a dependency-direction or vocabulary convention
  honestly and prove neither runtime behavior nor a complete dependency
  graph. Their names say so (`*_source_spells_*`, `*_sources_spell_*`), and
  each points to the behavior or type proof that owns the invariant.
  Checking serialized output, diagnostics, protocol data or generated
  artifacts is ordinary behavior testing, not this class.

**Physical compilation placement** — where the test code compiles:

- **Source-module unit test** — `#[cfg(test)]` modules in `src/**`.
- **In-crate lib test** — sources under `tests/`, compiled into the crate's
  own test build because they need `#[cfg(test)] pub(crate)` seams.
- **External Cargo integration target** — `tests/<domain>/main.rs`, sees
  the published API only.

A test does **not** become a deterministic contract merely because it must
compile into the lib test binary to reach private seams. A test that kills
a real process remains boundary conformance even when it physically lives
in the in-crate test tree. That is why the in-crate tree has two roots:

| Namespace | Sources | Semantic class | Physical placement |
| --- | --- | --- | --- |
| `scripted_suites::` | `tests/scripted/` except `app_server/` | deterministic contracts | in-crate lib test via `src/lib.rs` |
| `local_runtime::session_runtime_manager::tests::` | `tests/scripted/app_server/` | deterministic contracts | the manager's private `#[cfg(test)] mod tests` |
| `boundary_suites::` | `tests/boundary/` | boundary conformance | in-crate lib test via `src/lib.rs` |

The namespace prefix is the stable semantic marker and is part of the CI
contract: jobs select or exclude classes by prefix
(`cargo test --lib -- boundary_suites::` / `-- --skip boundary_suites::`).
The compiled namespace, not the directory, is what a selector sees:
`tests/scripted/app_server/` is included by
`src/local_runtime/session_runtime_manager.rs` as that owner's private test
module, so its App Server host, connection, loopback transport and residency
contracts can reach the manager's `cfg(test)` probes and gates without
making them `pub(crate)`. It is therefore **not** under `scripted_suites::`.
The contracts shards execute it with the rest of the library outside
`boundary_suites::`. Do not move it or widen the owner's
visibility to make the directory match a selector.

## Why anything compiles into the crate's test build

Two seams may not exist in the published API: a scripted `ModelAdapter`
behind a real catalog binding, and a scripted `ContextSummarizer` behind a
real context runtime. An external integration-test binary can only reach
`pub` items, so any suite needing these seams compiles into the crate's own
test build via `src/lib.rs`, where the seams are `#[cfg(test)] pub(crate)`.
Boundary suites additionally need the process-death child entry point and
the subagent registry's staged-child seam, which are likewise
`#[cfg(test)]`-only. Sources stay under `tests/` so `src/` carries
production code only; Cargo auto-discovers integration targets from
`tests/*.rs` and `tests/*/main.rs` only, so neither in-crate tree is also
built as a separate test binary.

`tests/support/` is the shared in-crate fixture layer (scripted adapters,
conformance drivers, settlement assertions); `tests/common/` is shared with
the external integration targets. Boundary suites use the same fixtures —
a boundary test may legitimately drive a scripted model adapter while its
invariant is a real process boundary. `tests/support/session_execution.rs`
is the real Session-execution rig: it reserves a `SessionRuntimeManager`
execution endpoint for a real catalog Session, launches the staged
`rustx-execution-client` sibling, admits it, and kills/reaps the child on
drop — compiled once for lib unit tests and once per integration target
via `tests/common`, so any fixture that dispatches the native `read`,
`find`, `ls`, or `grep` tool needs a bound route
(`native_fixture_with_execution`);
an unbound fixture honestly answers `Session execution unavailable`.

## In-crate deterministic contract suites

`tests/scripted/` mirrors runtime ownership:

- `agent/` — **the owner of generic execution semantics**: attempt state
  machine, terminal uniqueness/terminal-last, `AttemptOutcome`
  correspondence, request start/settlement lifecycle, exact request counts
  and ordinals, canonical Assistant commit rules, tool lifecycle and
  canonical result ordering, cancellation arbitration and structural
  settlement, transient retry with frozen replay, model deadlines, tool
  execution-liveness deadlines (hard/idle deadline arbitration, cancellation
  intent vs physical settlement, frozen admitted policy, batch exactly-once),
  unresolved-output carryover, publication interaction at the loop boundary,
  and the Agent-Loop half of single-generation safety: the
  malformed-tool-proposal boundary and the degeneration/budget guard share one
  suite pair (`malformed_tool_proposal`, `generation_safety`) proving one
  bounded corrective generation for all semantic anomaly classes,
  canonical-history exclusion, budget composition, and the
  cancellation-versus-rejected-generation race. Which *provider* evidence
  becomes a malformed proposal is owned by the `provider` target instead, and
  the degeneration detector's own algorithm — evidence threshold, chunk
  invariance, false-positive controls — is owned by the unit tests in
  `src/model/generation.rs`.
- `context/` — layered context ownership: `engine` (provider-independent
  projection, token accounting, typed historical compaction prefix selection, driven
  through `ContextEngine` directly), `compaction_pipeline` (the shared
  committed transition — plan → summarize → validate exact post-summary fit
  → durable commit → hot-state installation — driven through
  `execute_compaction` against a real `SQLite` store, with the full
  failure-atomicity matrix), `compaction_metadata` (summary lineage
  metadata extraction), `runtime_integration` (`AgentExecution` ↔ context
  boundary composition: proactive compaction, overflow compact-and-retry,
  failure classification, cancellation, continuation invalidation), and
  `runtime_multi_compaction` (multi-attempt `ConversationRuntime`
  composition: request reconstruction, client detach/reattach, frozen
  session summary model).
- `runtime_client/` — host/endpoint/protocol/transport contracts, including
  the transport-independent conformance matrix run through the direct
  endpoint and the internal JSONL framing over in-memory pipes. That framing's
  one production consumer is a running child's read-only live inspection
  socket; no process serves the Runtime Client envelopes to a client.
- `capability/` — capability snapshots, quiescent commits, environment
  materialization, and the executable-identity no-op contracts: a changed
  MCP executable binding (a managed Python package whose source edit moved
  its prepared state, or a configured server whose launch changed) is a
  new publication even with a byte-identical `tools/list` schema, an
  unchanged binding is a true no-op, and an already-leased old generation
  keeps serving while future admissions resolve to the new generation.
- `interaction/` — the durable interaction audit's runtime half.
- `background/` — the background registry contracts and the deterministic
  half of the `execution` intrinsic control plane (routing for detached
  tool executions).
- `tools/` — native registry contracts and the conversation task list.

## In-crate boundary conformance suites

`tests/boundary/` — each suite's invariant is a real boundary:

- `durable/process_death/` — the FND-06 matrix: a real child process (this
  test binary re-executed) frozen at a deterministic gate, ended with real
  SIGKILL, then recovery asserted against the durable authority.
- `background/text_spill` — real Bash execution through `bash-supervisor`.
  Covers oversized output, terminal inbound delivery, explicit background
  launches, and promotion at the foreground budget.
- `skill_launch` — Linux only. Skill discovery of Python and Node metadata
  records no `posix_spawn` or `exec` attempt. The recorder is an `LD_PRELOAD`
  library loaded into a fresh copy of this test binary; its negative control
  awaits `python3 --version` before the observer reads the log.
- `mcp_mrtr` — MCP multi-round-trip (SEP-2322) execution against a real MCP
  `2026-07-28` stdio child (this test binary re-executed as a guard-tool
  fixture server): one `ToolCall` stays one invocation across N bounded
  rounds with 0..N runtime-owned Interactions and exactly one terminal
  result, the opaque `requestState` round-trips byte for byte, unsupported
  Sampling/Roots/schemas fail before any prompt is published, and each
  cancellation frontier — before the first dispatch, while the Interaction
  is pending, at the continuation dispatch frontier in both directions — is
  decided through a deterministic barrier rather than a sleep. It also proves
  the typed interaction contract end to end: a mixed `enum`/`string`/
  `integer`/`boolean` form round-trips each answer as its own JSON type, a
  multi-select `enum`'s `minItems`/`maxItems` are enforced by the runtime
  before any continuation is dispatched, and an out-of-bound human answer is
  refused while the Interaction stays pending rather than failing the call.
  A second form declares scalars at the binary64 exact-value frontier — an
  `integer` whose entire legal answer set lies above the JavaScript
  safe-integer range, and a `number` bounded at `2^53` — proving that the
  exact values the runtime validated are the values the server receives, with
  one step outside either bound refused while the Interaction stays pending.
- `mcp_mrtr_managed` — the same contract end to end against a real managed
  `FastMCP` 4 child built by a real, network-bound `uv`: one model
  `ToolCall`, a negotiated `2026-07-28` connection, two real `tools/call`
  rounds, one runtime Interaction, one final `ToolResult`. Its form mixes a
  bounded `enum` with a free-form `string` in one schema, so the acceptance
  also proves the repaired typed schema mapping against a real server. It
  requires uv through the shared prerequisite (see
  [Prerequisites](#prerequisites)).
- `mcp_tasks` / `mcp_tasks_managed` — the MCP Tasks extension (SEP-2663) as
  an adapter-local remote sub-lifecycle of one admitted `ToolInvocation`,
  against the fixture child and a real managed `FastMCP` 4 child.
- `mcp_recovery` — MCP tool-call liveness, cancellation, transport loss,
  reconnection and last-known-good capability recovery over real MCP stdio
  children, ordered by the generic deadline's arming signal and a manual
  clock.
- `managed_selection` — real prepared `FastMCP` 4 sources entering the
  single frozen Agent registry, with source failure and exposure filtering
  independent.
The external `subagent` target additionally owns
`overrides` — the Issue #258 invocation-scoped override contract driven
against real composed runtime generations: replacement and isolation, the
dynamic delegation ceiling, Skill visibility, R1/R2 freeze, effective-profile
identity, and the Workflow half. The exact-identity algebra of the ceiling is
owned by the resolver's own unit tests, and the pre-staging refusal at the
model-facing Tool by the `subagent` intrinsic's unit tests; neither is
re-proven there.

- `subagent/conformance` — the child ownership boundary with real staged
  children (`sh`, own process group, real control socket): frozen authority
  crossing, registry lifecycle, exactly one terminal child notice, parent
  isolation, cancellation/drain across the boundary, and reliable routed
  Approval/Questionnaire control addressed by full conversation-local
  interaction references. It also proves root detach/reconnect presentation,
  child-death removal, and stale-response rejection. Also the Issue #178
  live-activity observation plane: activity projects while the lifecycle
  stays `Running`, a stalled or absent consumer changes nothing about child
  execution (the same workload fingerprints identically with no observer, a
  draining consumer, and a stalled one), a stalled parent projection
  coalesces superseded activity and converges on the newest revision,
  foreground live tool progress projects while the tool runs and is never
  durable (and is readable only through the child-owned read-only inspection
  socket, which refuses mutation, survives observer reconnects, and settles
  held connections and its socket at child shutdown), a retry's next request projects retry ordinal zero, activity
  frames commit no parent journal facts and never enter parent model
  context or the result channel, the frozen execution profile is the only
  projected configuration, and snapshot repair serves the latest
  observation. A child is an ordinary
  `ConversationRuntime`; generic retry/deadline/cancellation/settlement
  semantics belong to `scripted_suites::agent` and must not be replayed
  here.
- `subagent/execution_routing` — the subagent half of the `execution`
  intrinsic: status/cancel routing and terminal answer delivery against
  real staged children, including activity frames racing terminal
  settlement (dropped, never rewriting the terminal).
- `runtime_client/mcp_capability` — capability projection over a real MCP
  stdio child server (this binary re-executed in fixture mode).
- `runtime_client/python_capability` — capability projection over a managed
  Python tool package (Issue #174): a real, network-bound `uv` environment
  build serving a real `FastMCP` stdio child.

Every one of these is platform-sensitive (process groups, signals, unix
sockets, shell supervision), so the `boundary_suites::` prefix runs in the
`rust-boundaries-shard` lane. Scripted boundary suites are compiled on Linux only;
the macOS lanes cover the platform-sensitive boundary tests natively. When a
change touches a primitive that differs across operating systems, run the
suite locally on each affected platform.

## External integration targets

A separate Cargo integration-test binary exists because it represents a
meaningful domain/boundary/dependency topology:

| Target | Boundary | Suites |
| --- | --- | --- |
| `provider` | one adapter over the in-process `FixtureServer` | request serialization, protocol translation, stream parsing, normalized error mapping, ToolCall acceptance and malformed-tool-proposal classification, capability/context translation at the adapter, opaque request params, opt-in live smoke |
| `conformance` | the external provider-emulator process | composed Agent Loop / lifecycle / Workflow conformance through the real runtime and a real provider boundary |
| `durable` | file-backed SQLite | recovery classification, pending-inbound inbox, publication store contract, interaction audit store, transcript history |
| `process` | the real `rustx` binary / local composition | the public CLI contract (bare help, retired launch grammar rejected without effects), App Server over real stdio and WebSocket processes, composition identity, capability startup isolation, runtime config, committed-example resource composition, the explicit local-execution composition (Session Client launch/admission/drain and `sessionId`-routed file queries — plus the ignored, Linux-only `explicit_composition_reads_from_client_mount_namespace` opt-in proof, run only via `test-support/prove_execution_mount_view.sh` alongside the boundary-layer `filesystem_operations_use_the_private_mount_view`; the process proof runs a bound `command/exec`, and the script separately runs the native Agent Write/Read/Bash/Grep continuation test through an isolated Client mount) |
| `subagent` | the child-process boundary | named definition admission/resolution, frozen-policy handshake through a real launched child, end-to-end parent/child composition under a real App Server parent, the running child's internal read-only inspection socket |
| `tools` | OS/tooling boundary | Bash supervision, Read/Write/Edit/Grep/Find/Ls, Skills, MCP config/runtime, uv backend, managed `FastMCP` materialization |
| `cfg3_catalog` | real configuration source files | CFG3 source resolution, shadowing and replacement, native writers' commit races and stale-write refusal, frozen model/provider invocation identity |
| `cfg3_managed_output` | durable identity domains | typed Session/Node/Conversation/execution identity validation and serialization; output locators are independent of execution IDs |
| `contracts` | none (pure) | serialization fixture round-trips, committed configuration examples |

For the Linux Execution Client mount proof, run
`test-support/prove_execution_mount_view.sh`. It stages the Server and Client
test artifacts, runs the separate mount cases for App Server commands and
Client filesystem operations, and exercises live Agent Bash Read/Grep,
Workspace Python, Managed Python and stdio MCP. The shared-binding case
puts the authored Agent and Workflow definitions in the Client overlay.
Root and Workflow reads see its markers, and the delegated Subagent writes,
edits, reads and runs Bash through the same binding. Session drain observes
the supervision socket close and reaps the Client. The configuration cases
cover cold Session load, explicit reconciliation and automatic watch updates.
They exercise both a missing Server path and a separate Server decoy and
check that an invalid Client-side collection retains the last admitted
definition.

Browser scenarios driving native tools create and enroll the exact testing
Session before connecting the browser. The ordinary browser connection and
history-only fixtures still use the same bare server startup.

The stdio MCP canonical-executor test holds the fixture's `mutate` response
behind a parent-created marker until the real `ProgressReporter` has observed
its fractional progress. rmcp schedules notification handlers independently of
response delivery: receiving a result does not prove its preceding wire
notification reached rustX before the caller released progress ownership
([MCP liveness invariant](../docs/invariants.md#mcp-liveness-connection-generations-and-recovery-issue-205)).
The marker establishes ordering; its polling interval does not. The existing
progress deadline, exact fractional values, result, invalidation and physical
cancellation assertions remain in force.

## Verification profiles

CI selects a mergeable profile on open, reopen, push and PR edits.
Changing the base branch, title or description starts fresh verification
and supersedes the preceding PR run. A skipped edit run can hide the required
`Merge verification` result on the same commit. The planner checks
the head SHA, base SHA and base branch before and after listing files.
The gate requires the same comparison to remain current. Labels, authors and draft status
have no effect.

- **FAST** runs the relevant suites for allowlisted low-risk PRs.
- **FULL** runs immediately for every other PR, pushes to `main`, nightly
  runs and manual dispatch. Native STEP remains path-sensitive. Empty,
  malformed or incomplete file lists (including the 3,000-file API limit)
  select every active surface including STEP. API failures fail planning.
  Installed macOS conformance is a separate manual option.

FULL runs `python3 test-support/verify_lifecycles.py --formal-only` with TLC
1.8.0 and Lean 4.19.0. Set `TLC_JAR` and `LEAN_BIN` to the local tool paths.
Each TLC or Lean run, including every negative control, is a separate task
in its own temporary directory. Tasks run on one process per available CPU,
at most eight, and `--jobs 1` runs them serially. Output is printed in the
serial order, and the first failure in that order stops the run.
Every lifecycle model needs a TLC check and a negative control for each property.
A `lean:<theorem>` entry in `mutations.json` requires the model's Lean file.
Each public theorem needs a negative control and an axiom audit. A lifecycle
model with no Lean claims can run on its own with just TLC.
Omit `--formal-only` to run the Rust lifecycle and Web settings tests too.
CI checks root Rust witnesses against both shard inventories and checks Goal
and transport witnesses against passing workspace member results. Both shard
reports must account for every runnable test exactly once. A model
counterexample or an unexpected axiom fails verification.

### Generated cases

`VERIFICATION_PROFILE` selects the daily property budgets. Local runs default
to `fast`. Rust uses `test-support/property_runs.rs`. Web and TUI tests share
`protocol/app-server/test-support/property-runs.ts`.

| Tier | Work per case | FAST | FULL |
| --- | --- | ---: | ---: |
| A | Pure policy, codec or in-memory state | 128 | 512 |
| B | Local storage or a short async operation | 16 | 64 |
| C | Full runtime or UI | 4 | 16 |

Daily runs use seed `757`. Set `PROPTEST_RNG_SEED` and `PROPTEST_CASES` to
replay a Rust run. For fast-check, set `RUSTX_FC_SEED` and multiply the
profile budget with `RUSTX_FC_SCALE`. The browser tests sample inputs within
one running fixture.

The separate Nightly Goal workflow uses the run ID as its seed. Replay a
reported failure with `python3 test-support/verify_traces.py --seed <seed>
--cases <count>` and `TLC_JAR` set. The runner checks SQLite journals,
pending messages and reopened snapshots against `GoalLifecycle`. It also
requires TLC to reject a corrupted round at admission.

### Job selection

The `plan` job (`.github/scripts/verification.py`) owns selection. It reads
the pull request's changed files — each path with GitHub's change status and,
for a rename or copy, its original path — and decides the profile, the risk, the
affected surfaces (`rust`, `protocol`, `web`, `tui`, `dev`, `documentation`)
and which jobs run. Documentation is low risk but not
inert: the `contracts` target reads the top-level, `docs/`, Web and TUI
Markdown, so in FAST such a change selects the `documentation-contracts`
job, which runs that target alone (FULL runs it in `rust-contracts`). Every gated job runs only when the plan's
`run[<job id>]` is true, and the script's tests check that `ci.yml` gates
each job exactly that way.

**Risk.** Low risk is an explicit allowlist (`LOW_RISK` in
`verification.py`); every other path is high risk, unknown paths and an
unreadable or possibly truncated diff included. Low risk is:

- documentation (`*.md` at the top level, `docs/`, the Web and TUI READMEs
  and guides, `tests/README.md`, `LICENSE`) — Markdown under `examples/` is
  not documentation, it defines Agents, Skills and Workflows;
- Web presentation: `web-console/src/presentation/**` (the provenance check
  fails a file there that imports a client, protocol, binding, storage,
  fetch or WebSocket authority), the translation dictionaries, stylesheets
  and `public/`;
- leaf tests: `web-console/test/*.test.ts(x)`, `tui/test/*.test.ts`, browser
  specs and their screenshot references, when added or modified. A changed
  leaf test runs in FAST.

Removing or renaming a leaf test or a screenshot reference is high risk:
FAST runs only the tests that still exist and cannot notice coverage that
disappeared, so the removal needs FULL, and its review needs the replacement
proof or the changed test contract that justifies it. A rename is classified
by both of its paths. A change status GitHub does not document, or none, is
high risk.

Everything that owns behaviour is therefore high risk, including Web
connection, authorization, workspace admission and client ownership
(`web-console/src/connection/`, `src/workspaces/`, `src/client/`, …), the
TUI's command dispatcher, presentation state and protocol, shared test
fixtures and helpers, CI, manifests and all Rust.

**Browser FAST and FULL.** Both run the same build-once inputs, pinned
Chromium and one Playwright worker per runner; they differ only in the
selection the plan passes to `browser-prepare`:

- **FULL** — every test Playwright discovers, in six shards. The coverage
  gate fails unless all of them ran exactly once.
- **FAST** — one shard of the `@smoke` tests (startup and admission, the
  development launcher with the real Web carrier, App Server and Host,
  connection authentication, a native retry workflow, lost-acknowledgement
  model selection, configuration recovery, Harness primitives and an Agent
  screenshot reference), every test of a changed spec (or of a spec whose
  screenshot references changed), and, for a low-risk presentation change,
  the presentation contracts — every spec that holds screenshot references
  and every test tagged `@presentation` (the fixture matrices of the
  replacement ledger below) — then over two shards. The coverage gate fails
  if FAST selects no smoke test, omits a changed spec, names a changed spec
  Playwright no longer discovers, or, for a presentation change, selects no
  `@presentation` test; its summary says it is a subset, never full
  coverage.

**Merge.** `Merge verification` (the `verification` job) is the verdict, and
the repository ruleset "Merge verification on main" requires it from GitHub
Actions on `main`, with branches up to date, so a pull request whose check
is missing, pending, cancelled or failed cannot merge. The job always runs
and fails unless:

- every job the plan selected succeeded and nothing unselected ran;
- a high-risk change was verified by FULL;
- the tested head is current and the ordinary merge parents match the
  event base and head. For stacked PRs the first parent must have the base
  tree, the second parent must be the head, and the merge tree must equal
  an independent Git merge of the event base and head.

The run's summary names the pull request head, base and tested merge commit
separately; the browser inventory records the merge commit it checked out.

**When the base advances.** A new commit on the same base branch makes
the tested merge stale, even if the PR head is unchanged. Use GitHub’s
**Update branch** or merge or rebase onto the current base and push the
updated PR branch. This triggers a new comparison and check. Rerunning
the old workflow retains the old merge candidate.

**Capacity tests.** A test whose value comes from its scale — a thousand
turns, thousands of requests, 2,048 tool calls, 4,097 releases, a thousand
sessions — lives in a `scale` module beside the code it measures, so its
name contains `::scale::`. FAST skips that suite and FULL runs all of it;
the lane check requires the suite to be non-empty and completely executed
in FULL. An ordinary regression test may use small boundary cases, but it
never replaces a capacity test. When a change touches the logic a capacity
test measures, run it locally (see Running).

## How CI selects the classes

The CI jobs (`.github/workflows/ci.yml`) mirror the semantic classes. The
workflow's `cargo test` steps are the only selection source; this table
summarizes them and the lane check below verifies them against Cargo:

| Suite / group | Class | Linux lane | macOS |
| --- | --- | --- | --- |
| source-module unit tests (`src/**`) | unit | rust-contracts-shard | full |
| `scripted_suites::` | deterministic contracts | rust-contracts-shard | not compiled (`cfg(target_os = "linux")`) |
| `local_runtime::session_runtime_manager::tests::` | deterministic contracts | rust-contracts-shard | skipped |
| `boundary_suites::` | boundary conformance | rust-boundaries-shard | full (required) |
| bin and example harnesses | unit (examples include workload checkers and the lane checker) | rust-contracts-shard | bins only |
| `contracts`, `provider` targets | pure contracts / adapter translation | rust-contracts-shard | no |
| `durable`, `process`, `subagent`, `tools`, `conformance`, `cfg3_catalog`, `cfg3_managed_output` | boundary conformance | rust-boundaries-shard | core and full (required) |
| `rustx-execution-client:test bootstrap` | execution-boundary integration | rust-contracts-post | full (required) |
| `rustx-execution-client:test websocket` | execution-boundary WebSocket transport | rust-contracts-post | full (required) |
| `rustx-execution-client:bins` | execution-boundary unit | rust-contracts-post | full (required) |
| `test-support/fake-provider` pytest | emulator's own tests | rust-contracts-post | no |

- **quality** (ubuntu) — `cargo fmt --all -- --check`, both default-feature and
  `--all-features` workspace `--all-targets --locked` Clippy (`-D warnings`),
  strict `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked`,
  and the Python benchmark and native-test-preparation controller suites
  (`benchmarks/runtime`, `test-support`).
- **rust-contracts** prepares the root targets and executable siblings once.
  Four contracts shards run the library with `--skip boundary_suites::`,
  bins, examples, contracts and provider. Three boundary shards run the
  complementary library filter and external integration tests.
  The build uploads the lane checker and its receipt and does not run the check.
- **rust-member-build** packages member tests and default-feature helpers before any member tests run.
- **rust-contracts-post** runs the extracted tests, supervisor and client tests
  including bootstrap and WebSocket, and the emulator suite. It then restores
  both lane archives and checks both root lanes against the uploaded receipt,
  so the shards start without waiting for that check. **rust-docs**
  runs workspace doctests and checks rustdoc coverage independently.
- **native-schedules** runs Loom. See [Rust test shards](../test-support/rust-lanes/README.md)
  for evidence and report ownership.
- **rust-platform-core**, **rust-platform-boundaries** and **desktop-macos**
  are suspended. Their declarations retain platform-specific selection.
  Historical macOS timings describe the former policy.
- **tui** — independent Node/pnpm lane. `pnpm test` includes the real-child
  integration suite, which drives the actual `rustx` binary (built once by
  `browser-prepare`, including the `interactive-supervisor` sibling required
  for real stdio MCP; `browser-artifact.ts install-executables` verifies the
  commit, runner, Rust pin, Cargo command and manifest checksums and every
  staged file before it installs only the executables) over the real stdio and WebSocket
  transports against the provider emulator, with
  `RUSTX_REQUIRE_PROVIDER_EMULATOR=1`. The lane is not an owner of Rust
  semantic validation.
- **app-server-protocol** — `pnpm check:prepared` regenerates the schema and
  TypeScript with the `generate_app_server_protocol` example that
  `browser-prepare` built (installed and verified like the TUI binaries, with
  `browser-artifact.ts install-executables`) and fails on drift; locally,
  `pnpm check` builds the same example with `cargo run`. `pnpm typecheck`
  checks the fixtures and reference intersections.
- **Browser and Web client** — preparation, Web client, selected shard jobs
  and reporting. `browser-prepare` builds once from the checked-out source: `cargo build --workspace --bins --example
  document_artifact_fixture --example generate_app_server_protocol` and the only production Web build (`pnpm
  build`: Vite, then `provenance.ts --artifact` over the new `dist/`), both
  run by `web-console/scripts/browser-artifact.ts pack`. It records them
  (debug info stripped, symbols kept) with their identity — commit, runner
  platform and architecture, the `rust-toolchain.toml` pin it proved its
  compiler matched, the Cargo command, Node version and ABI, pnpm,
  Playwright, and checksums of the Cargo and pnpm manifests and lockfiles —
  and a checksum and mode per file, and takes Playwright's own `--list`
  inventory of the suite. It assigns whole spec files to the selected shards
  (six for FULL), heaviest first onto the lightest shard, by their measured seconds in
  `web-console/test/e2e/shard-weights.json` (a file without a measurement
  weighs its test count at the measured mean); Playwright's own `--shard`
  splits by test count, which put 1,298 s on one shard and 397 s on the other
  in run 39026668816. Refresh the weights from complete runs' shard
  reports with `node scripts/browser-shards.ts weights <report.json>...`;
  each file's weight is its mean wall span (until the next test starts, so
  fixture time outside a test's reported duration counts) over the runs
  given. Historical two- and three-shard measurements predate the current
  six-shard FULL layout. FAST keeps its one- or two-shard selection.
  Weights only steer balance: coverage is verified independently of them. Node native addons are not shared: `pnpm install`
  rebuilds them from the lockfile in every job. `web-client` (launcher
  `typecheck`/`test`, Web `typecheck`, `pnpm exec vitest run` with the
  `*.measurement.tsx` counters excluded, `check:i18n`, `check:provenance`)
  and the selected `browser-shard` jobs install those inputs only after
  `browser-artifact.ts install` verifies the identity against their own
  checkout and runner and every checksum, into a checkout holding no build
  output; any mismatch fails, and nothing is rebuilt in its place. Each
  shard runs `browser-tests.sh --test-list shard-<i>.txt` with one worker,
  after the script re-verifies the installed
  inputs (`RUSTX_BROWSER_PREPARED=1` selects that path instead of
  `cargo build`) and `provenance.ts --artifact` re-checks the installed
  bundle. `browser-report` ("Browser acceptance coverage", the one browser
  verdict) installs only the locked development dependencies with lifecycle
  scripts disabled. It merges the shards' blob reports into one HTML report
  with every trace and screenshot. `browser-shards.ts verify` passes only when
  every inventoried test of the selection ran exactly once in exactly one shard,
  against the inventory's commit and prepared inputs, and passed or skipped
  itself; a missing or empty shard, a duplicate, an unexecuted test, a FULL
  inventory smaller than discovery, a FAST selection without a smoke test or
  without a changed spec, or another identity fails it, as does any shard's
  failure. The preparation build refuses build-affecting overrides
  (`RUSTFLAGS`, `CARGO_PROFILE_*`, `CARGO_BUILD_*` except `JOBS`, compiler
  and linker flags, `NODE_ENV`, `VITE_*`, …), so the identity's `build:
  repository-defaults` plus the checksums of the Cargo, toolchain, pnpm and
  Vite configuration are its whole build configuration. Locally,
  `pnpm test:e2e` stays self-contained: `pnpm build && bash
  scripts/browser-tests.sh`, which runs `cargo build` itself.
  Session-bound filesystem coverage also exercises a Client-mounted
  directory watcher, exact descriptor authority across rename and restore,
  and control-lane unwatch while the data lane is held. The explicit Linux
  mount proof is `test-support/prove_execution_mount_view.sh`.

The Client member tests in `crates/execution-client/src/changes` cover
WorkspaceChanges baselines, Git metadata isolation, physical file captures,
scoped rename endpoints and on-demand comparisons. The opt-in
`filesystem_operations_use_the_private_mount_view` test exercises both the
Git and fallback capture paths against the real Client. The Server's
scripted and conversation-runtime suites exercise normalized publication
and cancellation through an admitted Client.

### Refreshing browser shard weights

The latest refresh used five successful Full runs of #760 with six
single-worker Playwright 1.63.0 reports each. Every inventory had 927 cases
with three intentional skips. The table covers all 180 spec files.
With weights taken from the other four runs, the slowest
shard of each run would fall from 1,177 s to 1,048 s on average. Use the
original per-shard reports so adjacent test starts include fixture work
without interleaving workers.

From `web-console` with Node 24.22.0, pnpm 11.13.1 and the locked dependencies,
run the following in Bash while the artifacts are available. For a later
refresh, substitute successful Full runs and check the keys against the current
Playwright inventory for new, removed or renamed files.

```bash
set -eu
dir=$(mktemp -d)
for run in 52859308066 52740665170 52706059018 52671588115 52528720311; do
  dest="$dir/$run"
  gh run download "$run" --name browser-inventory --dir "$dest"
  gh run download "$run" --pattern 'browser-shard-*' --dir "$dest"
  for shard in "$dest"/browser-shard-{1..6}; do
    cp "$shard"/shard-report/{identity,report}.json "$shard/"
  done
  node scripts/browser-shards.ts verify "$dest/browser-inventory.json" "$dest"
done
node scripts/browser-shards.ts weights "$dir"/*/browser-shard-*/report.json
```

No cases were replaced or consolidated. Activity, Agent, chat spacing and
shell dropped only unconsumed success screenshots in `/tmp`. Reference
comparisons, sampled pixels, explicit evidence attachments and failure
artifacts remain in place.

### Browser presentation matrices

A native browser workflow (a real App Server, provider emulator and Agent
execution per test) proves business semantics once per distinct failure
boundary. Locale, theme and width are presentation dimensions: each value
stays covered, by a retained native run or by a stable fixture or component
test that asserts the same UI, but not every combination re-executes the
Agent. Distinct runtime boundaries — lost acknowledgement, reconnect, Stop
and late output, compaction ownership, retry transitions, model adoption —
are never merged into one run.

| Removed native run | Invariant | Retained or replacement proof | Saved (CI run 39015122730) |
| --- | --- | --- | --- |
| `model-retry` en dark, zh light | timeout retry disclosure, recovery placement, Stop during retry, late output hidden | the same workflow in en light 1440 (plus reload) and zh dark 390; `model-retry-presentation.spec.ts` (fixture: native Trace retry states) for en and zh × light and dark × 1440 and 390, active and settled: copy, active state, readable contrast in the theme, in-viewport without overflow, disclosure by pointer and keyboard, settled placement before the reply; both locales' timeout/active/settled copy in `test/model-retry.test.tsx` | 8.4 s + 8.8 s |
| `compaction` en dark, zh light | failed and held manual compaction, reconnect, automatic compaction after a questionnaire, projection history, Stop and late output | the same workflow in en light 1440 (plus reconnect and reload) and zh dark 390; the Context summary card in en and zh, light and dark, 1440 and 390 in `compaction-summary.spec.ts` (fixture) | 9.5 s + 9.9 s |
| `live-model` profile selection (1440, lost), (390, received) | same-model profile mutation with a received or lost acknowledgement, frozen admission, reload without replay, provider request parameters | (1440, received) and (390, lost): each acknowledgement outcome and each width once; neither the placement nor the lost-ACK recovery depends on the other | 7.1 s + 6.6 s |

Both replacement matrices are tagged `@presentation`, so a low-risk Web
presentation change, which merges on FAST, still runs every locale, theme
and width of them (`test/browser-verification.test.ts` checks the
discovered suite selects all eight cases of each).
None of the removed runs held a screenshot reference; their captures went to
`/tmp`. Each replacement was checked against a deliberate violation: a wrong
Chinese retry label fails `model-retry.test.tsx`, a fixed dark retry summary
colour fails the four dark `model-retry-presentation` cases, and a wrong
English projection description fails the four English `compaction-summary`
cases.
The suite shrank by six native runs (about 50 s of test time) and gained four
fixture cases (about 7 s). Fixture-based matrices (`trajectory`, `agent`,
`shell`, `settings-presentation`) start no Agent and were left unchanged.

### The lane check

`examples/check_test_lanes.rs` keeps CI selection honest without becoming a
second copy of it. The workspace carries the `rustx` root package plus the
execution-boundary member crates (`rustx-confined-fs`,
`rustx-execution-protocol`, `rustx-execution-server`,
`rustx-execution-client`); every member's targets are inventoried, member
targets are displayed package-qualified (for example
`rustx-execution-client:test bootstrap`) so identically named targets never
conflate, and Cargo metadata defines the default members for bare selectors.
The checker parses the executing workflow commands and shard specs.
With `--receipt` it requires an exact match for each native target and
asks that native binary directly through `--list --format terse [--ignored]`
(and runs `cargo test --workspace --doc --locked ... -- --list` across all
emitted rustdoc blocks for doctests, attributing each doctest to the
`Doc-tests <crate>` banner Cargo prints before it) — so filters, `--skip`,
features and `cfg` are Cargo's, rustdoc's, and libtest's own semantics. The
workspace-wide listing keeps the doctest step's feature unification and
reuses its build. The doctest listings a run needs first are made
concurrently, and Cargo's package identity variables from `cargo run` are
removed so ring's build script does not rerun. When a successful global
`--ignored` query for an exact `(features, target)` already returned an empty
set, a subsequent `ignored`-only query with a single non-empty `[A-Za-z0-9_:]+`
filter atom reuses that empty result directly; all positive queries,
non-empty/absent/failed globals, and all other argument shapes still query
Cargo or the native binary directly. Every test job declares its profiles
(`env: VERIFICATION_PROFILE: fast`, `full` or `fast full` — not a `RUST*`
name, which the Rust cache would hash into its key) and must be gated by
exactly `if: fromJSON(needs.plan.outputs.run)['<its id>']`. Individual
test steps must run unconditionally. The checker fails
for:

- a Cargo test target (lib, bin, example, integration test, bench, doc) selected by no
  executing FULL Linux step (`--no-run` and `--all-targets` without `--doc`, as
  well as FAST steps, do not count);
- a Linux-discovered runnable test or doctest that no FULL Linux step executes,
  the capacity suite and all discovered doctests included;
- a step that selects no runnable test of a lib, integration-test, bench, or
  doc target;
- a positive filter that matches nothing, only `#[ignore]`d tests, or only
  `--skip`ped tests, and a `--skip` that excludes nothing;
- a suite in its `REQUIREMENTS` table that is missing or not fully executed
  in its profile on its platform. FAST retains the documentation contracts.
  FULL requires the whole `::scale::` suite, key Stage 3/4 modularized
  suites, pure `contracts`/`provider`/`runtime_benchmark` targets, and explicit
  `doc` plus all 6 documented owner symbol suites;
- a test job without a declared profile or the canonical plan gate, and a
  step, Cargo artifact receipt, libtest output, or rustdoc block output it
  cannot interpret exactly;
- a receipt whose `build-finished` record names a commit other than the
  checked-out `HEAD`.

Discovery is native and the CI lanes run it on Linux. `--job` restricts
discovery to the targets one job already built. Without `--job` it checks
every target of the host platform and compiles what is missing. macOS
product tests run locally with `cargo test`.

Discovery owns the output it parses: each internal `cargo test ... --list`
passes Cargo's own `--color never` (before `--`), so an inherited
`CARGO_TERM_COLOR=always` — which the hosted Rust toolchain action exports —
cannot hide a harness's `Running` line. A harness it cannot recognize is an
error, never an empty inventory; a recognized bin or example harness may
list no test.

Its deterministic tests run with `--examples` in rust-contracts. Besides
the selection rules over a stand-in inventory,
`real_cargo_discovery_is_independent_of_inherited_color` runs the
production discovery with real Cargo over a small fixture package (its own
temporary directory and target directory), once with
`CARGO_TERM_COLOR=always` and once with `never`, each set only in a
re-executed child's environment.

### Measuring verification cost

Compare only runs with matched conditions: the same lane, runner image,
toolchain and cache state. Pull-request runs restore the caches published by
`main`, so two PR runs in the same window are comparable; a failed or
cancelled run is diagnostic evidence, not a timing baseline.

- **Cache state**: the `Cache Rust dependencies` step logs either
  `Restored from cache key "…" full match: true|false` or `No cache found`.
  A miss turns dependency compilation into part of the first build step.
- **Compilation vs execution**: Cargo's `Finished … in` line is the build
  span of one command; libtest's `finished in` is execution of one harness.
  A `cargo test` step's duration is their sum plus process startup, never
  pure test time. The boundary lane separates them with `--no-run` steps.
- **Library units**: two commands share compiled work only when they build
  the same unit. Compare artifact hashes rather than command lines:

  ```bash
  cargo test --all-features --test process --no-run --message-format=json \
    | jq -r 'select(.reason=="compiler-artifact" and .target.name=="rustx") | .filenames[0]'
  ```

  Features, `cfg(test)` and dev-dependency feature unification (any test or
  example target in the invocation) each select a different unit. The macOS
  lane keeps `CARGO_BUILD_JOBS=2`: a single rustX library compilation peaks
  near 3.5 GB RSS there (`/usr/bin/time -l`). The two compile steps hold the
  ordinary library and the `cfg(test)` harness in separate cargo invocations,
  so they never overlap; the remaining pairings fit the 7 GB runner while two
  codegen workers cover the long serial front-end inside each big unit.
- **Browser acceptance**: each `browser-shard-<i>` artifact holds
  Playwright's JSON report of that shard (`shard-report/report.json`):
  `stats.duration` is the shard's run and each result's `duration` covers one
  test, including the fixture it starts; their difference is time outside
  test bodies. `browser-report` prints a per-shard table (tests, wall time,
  summed test time) in its step summary, and the critical path is
  `browser-prepare` plus the slower shard plus `browser-report`. Runner
  minutes are the sum over preparation, Web client, all selected shards and
  reporting.

## Prerequisites

Linux CI checks for a loadable libclang 11 or newer that can parse a C
translation unit using `stdarg.h` without errors. If none is usable, it
installs `libclang-dev` and checks again. Bindgen receives the selected library
via `LIBCLANG_PATH`. Other native and Office prerequisites use
`.github/scripts/install_ubuntu_packages.py`.
The installer uses the Ubuntu image's `/etc/apt/apt-mirrors.txt` and retains its
suites, components, and signing keyrings. It tries the official HTTPS Ubuntu
archive first, then the runner's Azure Ubuntu mirror. APT uses a 10-second
connection/read idle timeout with zero extra per-file retries. An index or
package failure fails the job. The `.github/scripts/test_*.py` checks cover
the installer on every CI run.

Mandatory prerequisites fail closed; only explicitly opt-in tooling may
skip:

- **Real executables.** Tests that exec `bash-supervisor`,
  `interactive-supervisor`, `workflow-renderer`, or `rustx` via sibling
  resolution require `python3 test-support/prepare_native_tests.py -- cargo test ... --no-run`
  so the current package binaries are staged beside every emitted test harness
  executable; integration targets also receive `CARGO_BIN_EXE_*` from Cargo,
  and external Node/TUI suites use `cargo build --bins`. A missing executable
  fails the spawn clearly without falling back to ancestor directories.
- **A verified case-insensitive filesystem on macOS.** The `process` target's
  reserved-configuration-name startup regression probes the temporary
  volume using file identity. If it is case sensitive, the fixture uses
  system `hdiutil` to create and mount an isolated case-insensitive APFS
  image. It verifies that the literal lowercase metadata path resolves to
  each physically authored alias before testing rejection; unavailable
  fixtures fail rather than skip. Running the `process` target on macOS
  exercises this test, including the no-runtime-storage and
  unchanged-document checks.
- **uv and Python 3.12** (the provider emulator and managed `FastMCP`
  children). Every uv-dependent Rust test resolves uv through
  `common::provider_emulator::required_uv`: a local checkout without uv
  skips with a "was NOT exercised" message, and with
  `RUSTX_REQUIRE_PROVIDER_EMULATOR` set a missing uv fails. CI sets it on
  every step that runs such a boundary. The TUI integration suite applies
  the same variable to uv and to the built `rustx` binary.
  Managed Python acceptance can also use
  `RUSTX_MANAGED_PYTHON_TEST_WHEEL_CACHE` with a pre-seeded uv cache for the
  test interpreter. Seed both `fastmcp==4.0.3` and
  `fastmcp-tasks==4.0.3` for the full boundary suite. The real Client
  fixtures copy the cache into each private Store and run actual offline
  resolution and installation before the MCP assertions.
- **`python3` on the supervised PATH** — required, never skipped, by the
  Linux process-containment escape regressions.
- **Container engine** — `pnpm test:e2e` requires Docker or Podman
  (`CONTAINER_ENGINE`) on Linux x86_64 and fails otherwise.
- **Opt-in only:** the `#[ignore]`d live provider smoke tests (credentials),
  measurements and fixture generators. They never run in CI and are not
  correctness coverage.

Every Rust-bearing lane restores a `Swatinem/rust-cache@v2` lineage of its
own before its first cargo command, named by a per-lane `shared-key`. Two
properties keep that an optimization rather than a semantic input:

- the cache holds the **dependency graph only** — workspace crates are
  excluded, so rustX itself and all of its test code are compiled from the
  checked-out source on every run;
- a cold, stale, or evicted cache changes how much dependency compilation is
  repeated and nothing else. It can never decide which tests are selected or
  what they prove, and a completely cold runner remains a supported CI state.

Sibling lanes deliberately do not share one key: GitHub cache entries are
immutable and the lanes start concurrently, so a single shared key would let
whichever lane finishes first freeze its own smallest `target/` as the entry
every other lane then restores and could never correct.

Cache *ownership* is separate from cache *use*: every lane may restore a
compatible cache, but only a trusted push to `main` publishes one. Each cache
step carries
`save-if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}`,
so pull requests — including those from forks — are consumers only. The
reuse path is `main` cache → a later run with a compatible key, which keeps
the repository's shared cache budget owned by one trusted publisher instead
of every PR.

## Where does a new test belong?

First decide the **semantic class** by the invariant, not by where similar
code lives:

- **The invariant is a real process/signal/stdio/shell/filesystem
  boundary** → boundary conformance. If it needs a private `cfg(test)`
  seam, add it to the owning `tests/boundary/<domain>/` suite; otherwise it
  belongs to an external integration target.
- **The invariant is provable with scripted adapters / manual clocks /
  in-memory fixtures** → deterministic contract. If it needs a private
  seam, the owning `tests/scripted/<domain>/` suite; otherwise a
  source-module unit test or the pure `contracts`/`provider` target.

Then the owning domain:

- **A new Agent Loop invariant** (settlement, lifecycle, retry, deadline,
  cancellation, ordering): `tests/scripted/agent/`, using
  `support::fake`/`support::model` fixtures and the shared settlement
  assertions in `support::audit`.
- **A provider adapter translation/stream/error-mapping assertion**:
  `tests/provider/` over the in-process `FixtureServer`. Never route a
  one-field wire assertion through the emulator process.
- **A contract that only holds when the real runtime composes with a real
  provider boundary**: `tests/conformance/` over the provider emulator.
- **A durability/recovery contract**: `tests/durable/` (SQLite crash prefix
  + reopen); if the invariant is death of a real *process*, the FND-06
  matrix in `tests/boundary/durable/process_death/`.
- **Context planning/projection**: `tests/scripted/context/engine.rs`.
  **Compaction pipeline atomicity**: `tests/scripted/context/compaction_pipeline.rs`.
  **Runtime integration** (proactive compaction, overflow recovery,
  continuation invalidation): `tests/scripted/context/runtime_integration.rs`
  — prove the invocation at the boundary and rely on the pipeline owner for
  the internal transition; do not re-run the compaction algorithm through
  every runtime scenario.
- **A Subagent test**: only if it proves a boundary the Agent Loop suites
  cannot see (authority crossing, registry lifecycle, terminal notice,
  cross-boundary cancellation/drain, real process handshake). If the same
  test would pass verbatim against a non-child runtime, it belongs to
  `agent/` instead.
- **A feature integration test** should assert the lower layer's observable
  boundary result and rely on the lower layer's owner suite for the state
  machine itself.

Create a **new integration target** only when no existing target's
dependency topology fits — e.g. a new external boundary with its own
fixture process. Never split a target merely because a file grew. Assign a
new target to a lane in `.github/workflows/ci.yml` in the same change; the
lane check fails until an executing step selects it.

## Determinism rules

For race/cancellation/order tests — in *both* in-crate trees:

- identify the actual linearization point (a durable commit, a watch
  transition, a gate release) and synchronize on it with channels, watches,
  barriers, manual clocks, durable facts, or `#[cfg(test)]` hooks;
- never use `sleep` to manufacture an interleaving;
- wall-clock timeouts are outer liveness guards only — their expiry is a
  harness failure, never a verdict.

Provider request arrival does not prove that the runtime has consumed a
stream item. Before choosing a quiet observation baseline or injecting a
source fault, synchronize with the scripted producer's relevant boundary,
then wait for the projection to settle. Projection settlement drains current
input; it cannot fence an event the producer has not emitted yet.

Boundary suites are not exempt: the process-death harness freezes the child
at instrumented durable transitions or a control rendezvous before the
kill; it never infers a race from timing.

Shared settlement assertions (`support::audit`): exactly one attempt
terminal, terminal-is-last, outcome/terminal-fact correspondence, exact
trace comparison. Use them instead of restating the generic lifecycle in a
feature suite.

## Running

Run the focused tests for your changes. CI verifies each pushed head.

```bash
# Focused: one module, one target, one test.
cargo test --lib --all-features durable::sqlite::
cargo test --all-features --test process app_server::
(cd web-console && pnpm exec vitest run test/model-retry.test.tsx)

# The capacity suite (FULL), or one capacity test:
cargo test --lib --all-features --locked ::scale::

# FULL equivalents for local execution

# Unit tests + in-crate deterministic contracts + doctests (CI: rust-contracts):
python3 test-support/prepare_native_tests.py -- \
  cargo test --all-features --locked --no-run --lib --bins --examples --test contracts --test provider
cargo test --lib --bins --examples --all-features --locked -- --skip boundary_suites::
cargo test --test contracts --test provider --all-features --locked
cargo test --doc --workspace --all-features --locked

# Boundary tests (CI runs rust-boundaries-shard). Install uv first.
BOUNDARY_TARGETS='--test durable --test process --test subagent --test tools
  --test conformance --test cfg3_catalog --test cfg3_managed_output'
python3 test-support/prepare_native_tests.py -- \
  cargo test --all-features --locked --no-run --lib $BOUNDARY_TARGETS
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-features --locked $BOUNDARY_TARGETS
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --lib --all-features --locked -- boundary_suites::

# On macOS, run the seven external boundary targets prepared above, plus
# the unit tests and in-crate boundary suites natively:
python3 test-support/prepare_native_tests.py -- \
  cargo test --lib --bins --test durable --all-features --locked --no-run
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --lib --bins --all-features --locked -- \
  --skip local_runtime::session_runtime_manager::tests::

# Lane coverage for one CI job on its own platform, or every target here
# (--all-features reuses the library the test targets already compiled):
cargo run --profile test --all-features --locked --example check_test_lanes -- --job rust-contracts-shard
cargo run --profile test --all-features --locked --example check_test_lanes

# Everything, the safety net (it does not prove the CI lanes' selection or `--doc`):
python3 test-support/prepare_native_tests.py -- cargo test --all-targets --all-features --locked --no-run
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-targets --all-features --locked

# One domain target:
cargo test --test durable --all-features

# The in-crate scripted contract suites only (Linux only — the suite
# declarations are cfg(target_os = "linux") and do not compile on macOS):
cargo test --lib --all-features scripted_suites::

# UI detach while the real Execution Client has blocked data and full control:
python3 test-support/prepare_native_tests.py -- cargo test --lib --all-features --locked --no-run
cargo test --lib --all-features --locked detach_during_data_and_control_backpressure

# The App Server contracts under the manager's private test module:
cargo test --lib --all-features local_runtime::session_runtime_manager::tests::
```

## Visual Workflow authoring

`web-console/test/e2e/workflow-visual.spec.ts` drives create, typed bindings,
structured output, concurrent next steps, real Start reconnection, nested Loop
copy/paste and one-step layout history against the real App Server and
Product Host. It records a reproducible trace and full-shell PNG evidence;
its 256-node fixture records render/layout durations against declared budgets.
`workflow-editor.spec.ts` retains scope/join/unknown-contract, conflict, keyboard
and number-fidelity browser regressions. The full browser inventory discovers
both specs automatically; targeted runs do not replace the FULL profile.

`tests/fixtures/workflow/visual-authoring.json` contains a real Start, concurrent
one-round Loops, their join, a counting Loop with a Variable Assigner and author metadata. `runtime::workflow::tests::editor_authored_nested_file_executes_keyed_results_and_both_loop_exits`
executes that shared fixture using native runtime owners and checks actual
concurrent graph/Loop values and author-metadata isolation. It is a source-module unit
test, not another runtime API. Existing native file-authoring tests own complete
revision/CAS/digest and lost-ACK guarantees. See [the invariant/evidence map](../docs/workflow-visual-editor.md#verification).
