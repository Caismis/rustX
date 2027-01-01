---
name: verify-rustx-durable
description: "Formally verify atomic final model settlement (Session::settle_model_turn) in crates/rustx-session and Code Mode replay using TLA+, TLC, Lean and /statechart. Reach for this skill whenever modifying final settlement transactions, timer checkpoints, provider outcomes and assistant acceptance, pending steering adoption at turn boundaries, stop-hook reservations, or crash/reopen recovery."
---

# Verify `rustx-session` Final Settlement

Check ordinary assistant acceptance and workflow output separately. A timer can persist a display prefix. A prefix neither certifies a provider outcome nor licenses tool execution. On the ordinary path provider completion, canonical output and the selected boundary become visible together. A workflow can record completion first, then decline the proposal or accept a message in a later transaction.

## Coverage and sync record

**syncCommit** `65c38422bf6f10c81187b734ac2a73901d351c4a`

| Model action | Rust correspondence |
| --- | --- |
| `TimerCheckpoint` | `Session::persist_held_publication` in `sqlite/publication.rs`. One bit abstracts a nonempty timer checkpoint. |
| `BeginSettlement`, `WriteProviderP` | `Session::settle_model_turn` in `sqlite/final_settlement.rs` validates the request and stages `ModelRequestCompleted`. |
| `KnownOutcome`, `Decline` | `finish_unaccepted_request` in the agent execution path records completion before workflow protocol validation. An unaccepted proposal can remain without a canonical message. |
| `WriteCanonicalC` | `accept_assistant` runs inside ordinary settlement or `Session::accept_workflow_message`. A workflow enters this stage with an already durable outcome. |
| `WriteBoundary` | Ordinary settlement selects completion, steering adoption, staged input, pending hooks or tool requests. The workflow marker represents only the accepted message receipt. Workflow execution and its later terminal belong to the workflow owner. |
| `CommitTx`, `FaultRollback`, `CrashAndReopen` | SQLite publishes all staged writes together or discards them. An existing workflow outcome survives rollback. |
| `RejectDuplicateRetry` | A second acceptance cannot replace the committed boundary or increment the terminal count. |

[Regression tests](../../../crates/rustx-session/src/sqlite/final_settlement_tests.rs) cover fault rollback, reopen, duplicate retries, raw tool suffixes, and staged producer input. [Process-death tests](../../../tests/boundary/durable/process_death/conformance.rs) check timer-only prefix recovery and rejection before execution. [Open work tests](../../../crates/rustx-session/src/sqlite/work/tests.rs) deny journal entry reads during recovery of an attempt without open tasks. Open tasks can still reference individual payloads by sequence.

TLC reached [284 states and 498 transitions](artifacts/report.md). The [chart](artifacts/chart.mmd) groups ordinary branches for display. Lean proves atomic normal acceptance, the workflow outcome prerequisite, preservation of known evidence, and the first committed boundary and terminal count over arbitrary finite lists.

## How to Run

Check whether covered files changed since `syncCommit`:

```bash
git diff --stat 65c38422bf6f10c81187b734ac2a73901d351c4a..HEAD -- crates/rustx-session/src/sqlite/{final_settlement,publication,work}.rs src/agent/execution
```

Set `STATECHART` to pstack’s `statechart/scripts/statechart`. Run from the repository root with the same jar used for replay.

```bash
base=.agents/skills/verify-rustx-durable
out=$(mktemp -d)
TLA2TOOLS="$HOME/.cache/tla/tla2tools.jar" JAVA="$(command -v java)" \
  "$STATECHART" "$base/model/FinalSettlement.tla" --config "$base/model/FinalSettlement.cfg" \
  --view "$base/model/FinalSettlement.view.mjs" --out "$out"
diff "$base/artifacts/chart.mmd" "$out/chart.mmd"
diff "$base/artifacts/report.md" "$out/report.md"
```

Use Java, TLC and Lean 4.19.0. Set `TLC_JAR` and `LEAN_BIN` if the jar is outside `~/.cache/tla/tla2tools.jar` or Lean is outside PATH. Run `python3 test-support/verify_lifecycles.py --formal-only` for all registered models.

[FinalSettlement.lean](model/FinalSettlement.lean) projects a transaction to its committed branch or no durable change. Across arbitrary lists of retries the first committed boundary survives, and the terminal count is one exactly for the terminal branch. This assumes atomic commit and rollback. [CodeModeReplay.lean](model/CodeModeReplay.lean) checks arbitrary finite sequences of checkpoints, approvals, dispatches, stops and reopens. A crash invalidates any pending or granted approval before dispatch. Dispatch never passes the committed frontier and the start count stays fixed after a stop. It assumes durable cursors survive reopen and checkpoints advance monotonically. TLC covers the intermediate states and worker interleavings within its bounds.

For durable models alone, run `python3 .agents/skills/verify-rustx-durable/model/check_models.py`. Each mutation must fail on its named property. The model abstracts inbox, hook and tool guards into a branch choice. Verify branch selection in Rust.

Run the paired Rust behavior regressions:

```bash
cargo test -p rustx-session --all-features --locked --lib -- final_model_ sqlite::work:: script:: wait::
```

## Telling a Real Bug from a Modeling Error

1. Read the shortest counterexample path in `/statechart`'s `report.md`.
2. Replay that exact sequence of steps against `Session::settle_model_turn` in a Rust test (`final_settlement_tests.rs`).
3. If the Rust code exhibits the violation, it is a **real bug**. Never weaken an invariant or hide a branch to make TLC green.
4. If the Rust code rejects a step that the model allowed, update the model action guard to match the real code and document why.

## Bounds, Assumptions, and What Is Not Covered

- **Bounds:** single conversation turn/stream, `faultsLeft = 1`, `crashesLeft = 1`, one optional timer checkpoint, workflow acceptance or decline, and five ordinary branches (`terminal`, `adopted`, `stage`, `pending_hooks`, `tools`).
- **Assumptions:** SQLite provides single-transaction ACID rollback on process crash before `COMMIT` and durability after `COMMIT` on a healthy OS/filesystem.
- **Not covered:** filesystem power-loss/fsync anomalies, SQLite page corruption, live in-memory observer ring buffer publication after commit (`install_model_settlement_observation`), multi-turn tool replay, or downstream workflow protocol decisions.

## Maintenance

Use `/maintain-formal-verification-skill` to keep `FinalSettlement.tla`, `artifacts/`, and `syncCommit` synchronized whenever `final_settlement.rs` changes.

## Code Mode replay and parking

The replay model covers the tool batch after the assistant requests tools. It does not change the model settlement transaction or its sync record above. The replay sync record and measured results live in [the replay report](artifacts/replay.md). Update the correspondence and rerun the checks when the worker loop, script journal, native wait arbitration or canonical batch transaction changes.
