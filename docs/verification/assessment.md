# Final assessment for [#757](https://github.com/Caismis/rustX/issues/757)

The [baseline](baseline.md) and [comparison](comparison.md) support retaining the new stale-reference check. The original Goal owner suite accepted that fault on both production revisions. All four targeted faults detected by the original owner suites still failed as expected. Both reproducible historical faults remained detectable. The header mutation did not establish body loss. No hand-written check was retired, so the combined and consolidated suites are identical.

The independent study remains open. The current results cannot establish an improvement in independent detection or false confidence. There is no matched evidence yet for the 60% scenario, 30% churn or 20% verification-token targets, the share completed by V2, median cost or flakiness. Keep the [proposed allocation](baseline.md#independent-sample-and-proposed-study-budget) separate from reported results.

## Review by module

The entries follow the [approved matrix](https://github.com/Caismis/rustX/blob/8c7131cd76149c17b24aa9fed5138216d25ee37b/docs/verification/rustx-verification-matrix.html). The table identifies the evidence used for each group. A retained check carries its existing scope.

| Group | Evidence and limits |
|---|---|
| Execution state machine | Reachable states crossed with six operations. Rejections must leave the machine unchanged. |
| Agent Loop | Parked tools released in generated orders. Journal commits and the next request must agree on call identity. Three native traces include retries and cancellation. |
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
| Background jobs | Failed publication followed by a receipt or exhausted budget. TLC rejects the missing first failure. |
| Bash and supervision | Retained native group cleanup, pipe-gated termination and terminal ownership checks. |
| Incremental UTF-8 | Prefix and EOF comparison with whole-buffer decoding. |
| Text scanning and edits | Disjoint edits in both orders, overlap diagnostics, BOM and incomplete input. |
| MCP transport | Two reconnects, four schema combinations and observed dispatch counts. |
| Code Mode and replay | Every scalar cut in a console record, adjacent incorrect offsets, truncation and existing replay witnesses. |
| Execution transport | Real replacement pair, late predecessor close, dispatch and confirmation. Lane identity matters even with equal generation. |
| Files and workspace | Replacement between reads, including identical bytes, and injected failure after each prefix. |
| Skills and extensions | Both competing reload orders, held leases and removal. Existing plugin refresh tests cover removed installations. |
| App Server and client | Generated request IDs, detachment and reinitialization through both conformance drivers. |
| Numeric protocol | Binary64 and exact integer representations compared across Rust and TypeScript, including negative zero. |
| Web projection and chat | Native deltas, read cuts, stream delivery and browser transcript order. |
| Settings and reset | Reread after acknowledged, rejected and uncertain writes plus browser reload and disk state. |
| Workbench and file feed | Keyboard focus at generated widths and split UTF-8 frames. A 65,536-character change can be lost when the next frame shares a read. The regression records this existing limitation without changing runtime semantics. |
| Terminal UI | Generated delivery selection, keyboard input and visible width. |
| Design and dependencies | Existing presentation and dependency rules plus Cargo graph exclusion of proof, concurrency, generator and fuzz dependencies in default builds. |
| CI and verification scripts | Historical gate replay, missing and stale evidence, selected jobs, member results, shard identities and skipped cases. |

## Reproduce the checks

Run from the repository root on Linux. Use the tool versions and release checksums in [CI](../../.github/workflows/ci.yml). Set `LEAN_BIN` to Lean 4.19.0, `TLC_JAR` to the verified TLA+ 1.8.0 jar and put the Verus distribution on `PATH`. Verus uses Rust 1.100.1 alongside the workspace toolchain.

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

The runner checks 27 paired models and their mutation controls. Fleet adds two standalone models. FULL requires 106 root witnesses in the runnable inventories and three passing member tests. The eight native histories matched their respective models. Each altered history failed at the expected prefix. These observations cover the recorded paths only.

Verus reported 11 verified items in `rustx-types` and six in `rustx`. The five groups cover retry selection and counters, Goal continuation and revision, workflow charges, context coordinates and cursor arithmetic, and image and response budgets. The reviewer must still check the external type specifications, caller preconditions and I/O. Loom exercises the production synchronization paths in a separate build. It cannot check OS-level cleanup.

## Merge and cost evidence

`Merge verification` requires the selected jobs on the reviewed head. FULL adds production proofs, schedules and traces, and includes the Fleet runner in formal verification. FAST retains its scoped client checks. [Scheduled fuzzing](../../.github/workflows/fuzz.yml) budgets 900 seconds per target for five targets, excluding setup and compilation. That is a configured limit. Actual search cost and yield remain unmeasured.

The [historical runs](replay.md) supply a reference point. Record the implementation PR's elapsed time and runner minutes with its exact head after CI finishes. A single run cannot establish a median change. Suspended macOS lanes remain outside the comparison.
