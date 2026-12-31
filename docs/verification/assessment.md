# Final assessment for [#757](https://github.com/Caismis/rustX/issues/757)

Keep the hand-written regressions. The [public comparison](comparison.md) found no loss and no additional detection on the scorable historical pairs. Removing fix-derived expectations from both suites left both unable to distinguish the scored faults. The original Goal owner suite also accepted an intentionally stale revision. The new reference enumeration rejected it. All four other targeted mutations remained detectable. No hand-written example was retired by this PR, so the combined and consolidated suites coincide.

[Baseline](baseline.md) · [Manifest and exclusions](../../test-support/study/cases.tsv) · [Screening log](../../test-support/study/history.tsv) · [Replay commands](../../test-support/study/README.md) · [Per-family checks](../../test-support/study/results/history.json) · [Omission matrix](../../test-support/study/results/omissions.json) · [Revisions and hashes](../../test-support/study/results/scope.json)

The [public experiments](comparison.md#public-contribution-experiments) also show which checks overlap. The image intersection property and Verus both caught an enlarged token budget. The supervisor's ordinary signal and cancellation tests missed a split child gate that Loom caught twice. The client examples and fast-check both observed a duplicated notification. These outcomes apply to their individual test selections.

The [independent study](baseline.md#independent-sample-and-proposed-study-budget) remains open under [#757](https://github.com/Caismis/rustX/issues/757). The public evidence cannot establish independent detection, false confidence, the 60% scenario, 30% churn or 20% verification-token targets, or the share completed by V2. [Cost measurements](costs.md) cover selected local commands and individual CI runs. The evidence does not establish unchanged CI medians or flaky rates.

## Merge decision

**Hold [#760](https://github.com/Caismis/rustX/pull/760#issuecomment-8171874188).** The [FULL study](full/README.md) recorded 16 dispatches, four passes and twelve failures. Its only successful cold B/C pair preserved the recorded inventories. No A/C pair passed. Two failed warm C runs lost all six Rust shards and trace replay after the member job failed. The release decision cannot rely on those partial timings or the earlier single-run baseline.

[Gate 0 passed](full/baseline.md) on the shared baseline. The first cold and warm attempts on the final dispatch revision had identical inventories and no failures. On [the PR run at 2df6805ae](https://github.com/Caismis/rustX/actions/runs/52445748522), native trace replay completed before member execution started. Six Rust shards, traces and member tests now depend on the builds independently. Neither the two baseline runs nor the PR run enters the paired cost sample.

The [Benchmark v2 review](https://github.com/Caismis/rustX/issues/757#issuecomment-8171864975) asks for six clean matched pairs per cache condition, at least 20 for a formal P95 claim, stable watch delivery, an independent build producer, and evidence of detection gains across at least three strata. The [v2 registration](../../test-support/benchmark-v2/README.md) freezes inputs for the expanded sample. Preservation on the first eight families does not establish preservation on the expanded sample. Discovery, false confidence, flake rate, warm local cost, memory, maintenance and CI cost bounds remain unresolved. The sealed sample remains closed. The CI trials used the production inputs of `0802e2324` before the integration of #761. Their results do not certify the new head.

The [expanded sample](../../test-support/benchmark-v2/qualification.md) includes 24 main-line candidates and 20 branch fixes. The review requires 20 and 15 scorable cases respectively. So far 20 and 14 qualify for owner comparisons. Four main-line candidates and six branch fixes remain excluded. The [live #366 trial](../../test-support/benchmark-v2/goal/README.md) reproduced the stale interrupt on an edited Goal. The earlier reopen trial exercised a different failure. The [#415 resume trial](../../test-support/benchmark-v2/resume/README.md) delivered the resumed message after the caller was cancelled before the ownership append. The original lists and sealed batches remain unchanged.

Only the two [TUI families](../../test-support/benchmark-v2/tui/trials.md) have complete owner comparisons so far. Both arms retained both detections and missed both after removing regression checks. The launcher comparison lacks complete Web controls. [A later PR run](https://github.com/Caismis/rustX/actions/runs/52479008443) failed during a live recursive workspace scan. The test now waits for shutdown before checking the same files in all comparison arms.

## Review by module

The entries follow the [approved matrix](https://github.com/Caismis/rustX/blob/8c7131cd76149c17b24aa9fed5138216d25ee37b/docs/verification/rustx-verification-matrix.html). The table identifies the evidence used for each group. A retained check carries its existing scope.

| Group | Evidence and limits |
|---|---|
| Execution state machine | Reachable states crossed with six operations. Rejections must leave the machine unchanged. |
| Agent Loop | Parked tools released in generated orders. Journal commits and the next request must agree on call identity. Five native traces cover retry, cancellation, parallel delivery and both approval orders. |
| Goal lifecycle | Current, stale and foreign references, numeric limits, two SQLite writers, process death before and after commit and an interrupted adopted round. |
| Permission and approval | Tool, mode, resource and elevation combinations alongside the existing executor denial checks. |
| Subagents and ownership | Generated canonical and corrupted names plus reservation visibility under Loom. |
| Workflow and scheduler | Reopen on both sides of cancellation, original claim ownership, charge deltas and racing terminal results. |
| Auxiliary execution | Existing dispatch races now check that primary history stays empty. |
| Fleet coordination | Six lane interleavings, receipt lookup failure and recovery, stop and restart, two standalone models. |
| Context and compaction | Generated checkpoint chains, retained suffixes, contiguous fragments and existing installation checks. |
| Mailbox and monitoring | Eight three-message source sequences and the existing two-message case compared with the ledger and next request. |
| Model adapters and images | Componentwise image intersection, debits, response thresholds, cumulative charges and malformed local streams. |
| Durable settlement | Existing process-death suite plus Goal transaction boundaries and reloaded message descriptors. A killed process cannot establish power-loss durability. |
| Durable byte carrier | Generated write widths and spill sizes, reopen, exact suffix and failed past-end read. |
| Session and lineage | Four upload cuts, physical paths after reopen and last-owner cleanup. |
| Cancellation gate | Loom orders parent cancellation against a child grant through the shared production gate. |
| Background jobs | Failed publication followed by a receipt or exhausted budget. TLC rejects a publication that claims success without an inbound receipt. |
| Bash and supervision | Retained native group cleanup, pipe-gated termination and terminal ownership checks. |
| Incremental UTF-8 | Prefix and EOF comparison with whole-buffer decoding. |
| Text scanning and edits | Disjoint edits in both orders, overlap diagnostics, BOM and incomplete input. |
| MCP transport | Two reconnects, four schema combinations and observed dispatch counts. |
| Code Mode and replay | Every scalar cut in a console record, adjacent incorrect offsets, truncation and existing replay witnesses. |
| Execution transport | Real replacement pair, late predecessor close, dispatch and confirmation. Lane identity matters even with equal generation. |
| Files and workspace | Replacement between reads, including identical bytes, and injected failure after each prefix. The [Linux replay](../../test-support/study/runtime/README.md#why-the-fourth-wait-timed-out) diagnosed lost coverage during directory replacement. The [shared baseline](full/baseline.md) now rechecks registration and reports newly discovered targets. |
| Skills and extensions | Both competing reload orders, held leases and removal. Existing plugin refresh tests cover removed installations. |
| App Server and client | Generated request IDs, detachment and reinitialization through both conformance drivers. |
| Numeric protocol | Binary64 and exact integer representations compared across Rust and TypeScript, including negative zero. |
| Web projection and chat | Native deltas, read cuts, stream delivery and browser transcript order. |
| Settings and reset | Reread after acknowledged, rejected and uncertain writes plus browser reload and disk state. |
| Workbench and file feed | Keyboard focus at generated widths and split UTF-8 frames. The feed now limits each newline-terminated frame separately. A valid 65,536-unit frame survives a shared read, and an oversized following frame still fails. |
| Terminal UI | Generated delivery selection, keyboard input and visible width. |
| Design and dependencies | Existing presentation and dependency rules plus Cargo graph exclusion of proof, concurrency, generator and fuzz dependencies in default builds. |
| CI and verification scripts | Historical gate replay, missing and stale evidence, selected jobs, member results, shard identities and skipped cases. |

## Reproduce the archived checks

Use a checkout of `29a02ed89` for this section. Current [test instructions](../../tests/README.md#generated-cases) cover the daily profiles and nightly replay.

Run from the repository root on Linux. Use the tool versions and checksums in [CI](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/.github/workflows/ci.yml). Set `LEAN_BIN` to Lean 4.19.0 and `TLC_JAR` to the verified TLA+ 1.8.0 jar. For the optional last command, put the [pinned Verus distribution](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/.github/workflows/verus.yml) on `PATH` and install Rust 1.100.1 alongside the workspace toolchain.

```sh
export PROPTEST_RNG_SEED=757 RUSTX_FC_SEED=757
python3 -m unittest discover -s .github/scripts
python3 -m unittest discover -s test-support
python3 test-support/verify_lifecycles.py --formal-only
bash docs/fleet/verification/check.sh
python3 test-support/verify_lifecycles.py GoalLifecycle ExecutionTransport
python3 test-support/verify_traces.py
python3 test-support/verify_loom.py
bash test-support/verify_verus.sh
```

The runner checks 27 paired models and their mutation controls. Fleet adds two standalone models. FULL requires 141 root witnesses in the runnable inventories and three passing member tests. The [trace selection](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/test-support/trace_cases.py) retains the original eight native histories and adds both approval orders from the independent-tool test. All ten matched their models. Each altered history failed at the expected prefix.

The execution server records reservations, pair commits, disconnects, successful sends and revocation at the binding and connection boundaries. Background jobs report ownership and publication from committed events. The registry reports abandonment after the failure callback returns. Goal replay checks that the second journal extends the one reloaded after process death, then compares both snapshots with their journal facts. The two approval traces use the runtime event histories from the cases where both tools were allowed. Denials remain covered by native assertions. These observations cover the recorded paths only.

Verus reported 11 verified items in `rustx-types` and six in `rustx`. The five groups cover retry selection and counters, Goal continuation and revision, workflow charges, context coordinates and cursor arithmetic, and image and response budgets. The reviewer must still check the external type specifications, caller preconditions and I/O. Loom exercises the production synchronization paths in a separate build. It cannot check OS-level cleanup.

## Generated histories after registration

The new checks run in the existing owner suites. These bounds describe the inputs to the checks. The public replay above used an earlier suite and supplies no detection estimate for them.

| Owner | Sequence and observable result |
| --- | --- |
| Session execution | Up to six reads, expirations or disconnects across two sessions. Recover the shared machine before reading, retain the session generation and reject stale control handles. |
| MCP | Up to eight operations across catalog lookup, listing error, invalidation and interrupted retirement. Check the peer's handshake and list counts, returned descriptions and final drain errors. |
| SQLite inbox and Goal | Interleave four admissions with edits, stale references, a failed commit, retry and reopen. Check the persisted message sequence and charged rounds. |
| Scheduled Workflow | Interleave two owners with cancellation, competing claims, recovery and settlement. Only settlement may remove pending work. |
| Approval | Vary both reply orders and all four allow or deny combinations. Check each executor's invocation count and the canonical result for its own call. |
| Compaction | Fold two to five batches through summary encoding and decoding. Compare each retired source set with the generated inputs and keep the unretired suffix out. |
| Config watcher | Enumerate three intermediate operations from six choices between initial subscription and final save. Check registration, wake recipients and drained paths at each step. The recording backend complements the real native tests. |
| File observation | Vary UTF-8 cuts and interleave up to 24 change and end notifications across two tracked IDs and an unknown ID. An ended operation cannot receive further changes. |

These tests do not establish arbitrary trace alignment, durability under power loss or a population rate of defects. Run `python3 -B test-support/benchmark-v2/verify.py` before comparing them with the shared baseline.

## Merge and cost evidence

`Merge verification` requires the selected jobs on the reviewed head. FULL runs Loom schedules, lifecycle checks and Fleet models. FAST retains its scoped client checks. Only the [nightly workflow](../../.github/workflows/nightly-traces.yml) replays randomized Goal journals against TLC.

The public comparison found no unique historical detection from Verus. The [decision on #760](https://github.com/Caismis/rustX/pull/760#issuecomment-8247679816) retired the proof toolchain and fixed trace suite. Earlier [cost measurements](costs.md) describe the selections in those runs.

Lifecycle models declare Lean proofs through `lean:` controls in `mutations.json`. A model keeps a proof only for a claim beyond TLC's finite bounds. GoalLifecycle keeps its induction over histories of any length. ExecutionTransport now uses TLC alone, because its proof only restated the freshness premises. All earlier proofs still run. The runner rejects missing or undeclared proofs and checks each public theorem's axioms and negative controls.

The [scheduled fuzz targets](../../.github/workflows/fuzz.yml) have a separate [search and replay comparison](../../test-support/study/results/fuzz.json). It includes the initial corpus hashes, build times, native regression IDs, toolchain, binary hashes, search counts and injected control. Replaying byte `df` distinguishes the deliberately damaged EOF handler. No scheduled job contributes to the per-PR gate.

Use a fresh checkout per run because libFuzzer grows the corpus in place. The run used Linux x86-64, nightly `69d1f356e`, cargo-fuzz 0.13.2 and the 11 committed seeds.

```sh
cargo +nightly fuzz build
for target in incremental_utf8 code_mode_wire execution_protocol text_edits model_response; do
  cargo +nightly fuzz run "$target" -- -max_len=4096 -max_total_time=900 -seed=757
done
```

See [observed CI and local process costs](costs.md) and the [historical runs](replay.md). Suspended macOS lanes remain outside the comparison.
