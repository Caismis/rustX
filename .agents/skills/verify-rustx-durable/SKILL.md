---
name: verify-rustx-durable
description: "Formally verify atomic final model settlement (SqliteConversationStore::settle_model_turn_native) in crates/rustx-durable and Code Mode replay using TLA+, TLC, Lean and /statechart. Reach for this skill whenever modifying final settlement transactions, publication terminal/canonical ordering, pending steering adoption at turn boundaries, stop-hook reservations, or crash/reopen recovery."
---

# Verify `rustx-durable` Final Settlement

This skill checks the transaction atomicity, ordering (`C => U => P`), terminal uniqueness, boundary exclusivity, and crash/reopen retry safety of `SqliteConversationStore::settle_model_turn_native` using TLA+, TLC and Lean.

## Coverage & Sync Record

- **syncCommit:** `9b57644a5b95afc490bc08340e06c6135d41f37b`
- **Covered implementation:**
  - `crates/rustx-durable/src/sqlite/final_settlement.rs`:
    - `SqliteConversationStore::settle_model_turn_native` (lines 360–674)
    - `SqliteConversationStore::final_publication_terminal_tx` / `validate_publication_terminal_tx` / `finish_publication_terminal_tx` (lines 48–121)
    - `SqliteConversationStore::canonical_publication_tx` (lines 124–230)
    - `SqliteConversationStore::adopt_pending_tx` (lines 234–355)
- **Covered Rust regression tests:**
  - `crates/rustx-durable/src/sqlite/final_settlement_tests.rs::final_model_faults_roll_back_provider_frames_canonical_and_terminal_together`
  - `crates/rustx-durable/src/sqlite/final_settlement_tests.rs::final_model_settlement_atomicity_survives_faults_reopen_and_duplicate_retry`
- **Model files:**
  - `model/FinalSettlement.tla`
  - `model/FinalSettlement.cfg`
  - `model/FinalSettlement.view.mjs`
- **Artifacts checked against `syncCommit`:**
  - `artifacts/chart.mmd` (13 chart states, 22 arrows; 133 distinct TLC states, 228 transitions)
  - `artifacts/report.md`
  - `artifacts/tlc.out` (TLC version and result summary)

Only advance `syncCommit` after verifying that every variable, guard, fault point, and commit boundary in `model/FinalSettlement.tla` still matches the updated Rust code.

## Model-to-Code Correspondence

| TLA+ element | Rust code correspondence |
| --- | --- |
| `BeginSettlement(b)` | Entry to `write_batch_without_prefix` + `stream.terminal_sequence` / `stream.settlement` / `prior_completion` / `has_tools == boundary.is_some()` guards (`final_settlement.rs:375-437`) |
| `WriteProviderP` | `persist_event_tx_with_requests(ModelRequestCompleted)` + `during:model_settlement_provider` (`final_settlement.rs:455-466`) |
| `WriteTerminalU` | `final_publication_terminal_tx` + `during:model_settlement_frames` (`final_settlement.rs:470-471`) |
| `WriteCanonicalC` | `canonical_publication_tx` + `during:model_settlement_canonical` (`final_settlement.rs:472-482`) |
| `WriteBoundary` | Mutually exclusive post-canonical boundary: `AttemptCompleted`, `adopt_pending_tx`, `stop_transition(PendingHooks)`, or `ToolCallRequested` (`final_settlement.rs:485-652`) |
| `FaultRollback` | Deterministic fault hooks (`fail_publication_terminal_remaining`, `fail_event_remaining`, `fail_adopt_remaining`, `fail_terminal_event_remaining`) aborting the SQLite transaction |
| `CommitTx` | SQLite `COMMIT` (`before:settle_model_turn` -> `after:settle_model_turn`) flushing staged rows atomically to disk |
| `CrashAndReopen` | Process death + `SqliteConversationStore::open_existing` at any stage before or after `COMMIT` |
| `RejectDuplicateRetry` | Re-invoking `settle_model_turn_native` after commit hits `PublicationViolation` without mutating durable state |

## Properties Checked

- **`TypeInvariant`:** every state variable stays within its exact domain.
- **`StagedOrder`** checks the transaction before commit. A staged boundary requires C, C requires U and U requires P.
- **`BranchAgreement`** checks that the selected branch determines both the staged and committed boundary. Reopening clears the volatile branch.
- **`ImplicationChain`:** canonical acceptance implies publication terminal, which implies durable provider completion (`C => U => P`).
- **`AtomicVisibility`:** on disk, provider completion (`P`), publication terminal (`U`), canonical acceptance (`C`), and the turn boundary are all visible together or none is visible.
- **`TerminalUniqueness`:** at most one `AttemptCompleted` terminal event is committed (`durableTerminalCount <= 1`), and it exists if and only if the committed boundary is `attempt_completed`.
- **`BoundaryExclusivity`:** tool calls, adopted pending steering, and pending stop hooks never coexist with `AttemptCompleted`.
- **`NoUncommittedLeak`:** idle, rolled-back, and committed states retain zero uncommitted staged mutations.
- **`NoDeadlock`:** no reachable non-terminal state gets stuck.
- **`EventualSettlement`:** under weak fairness of progress steps (with bounded `faultsLeft = 1`, `crashesLeft = 1`), the turn eventually settles durably and rejects duplicate retries.

## How to Run

Check whether covered files changed since `syncCommit`:

```bash
git diff --stat 9b57644a5b95afc490bc08340e06c6135d41f37b..HEAD -- crates/rustx-durable/src/sqlite/final_settlement.rs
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

Use Java, TLC and Lean 4.19.0. Set `TLC_JAR` and `LEAN_BIN` if the jar is outside `~/.cache/tla/tla2tools.jar` or Lean is outside PATH. Run `python3 test-support/verify_lifecycles.py --formal-only` for all eight models.

[FinalSettlement.lean](model/FinalSettlement.lean) projects a transaction to its committed branch or no durable change. Across arbitrary lists of retries the first committed boundary survives, and the terminal count is one exactly for the terminal branch. This assumes atomic commit and rollback. [CodeModeReplay.lean](model/CodeModeReplay.lean) checks arbitrary finite sequences of checkpoints, dispatches, stops and reopens. Dispatch never passes the committed frontier and the start count stays fixed after a stop. It assumes durable cursors survive reopen and checkpoints advance monotonically. TLC covers the intermediate states and worker interleavings within its bounds.

Run `python3 .agents/skills/verify-rustx-durable/model/check_models.py` to check both models and their negative controls. The recovery mutation rewrites an adopted boundary to tools during reopen. `CommittedBoundaryPersists` requires every committed boundary to survive reopening and duplicate retries. The other settlement mutations clear staged P while writing U, force the staged boundary to tools, or force the committed boundary to tools. TLC must reject the first with `StagedOrder` and each of the others with `BranchAgreement`. The choice of branch abstracts the inbox, hook and tool guards. These checks do not prove the Rust code chose the correct branch.

Run the paired Rust behavior regressions:

```bash
cargo test -p rustx-durable --all-features --locked final_model_
```

## Telling a Real Bug from a Modeling Error

1. Read the shortest counterexample path in `/statechart`'s `report.md`.
2. Replay that exact sequence of steps against `SqliteConversationStore::settle_model_turn_native` in a Rust test (`final_settlement_tests.rs`).
3. If the Rust code exhibits the violation, it is a **real bug** — never weaken an invariant or hide a branch to make TLC green.
4. If the Rust code rejects a step that the model allowed, update the model action guard to match the real code and document why.

## Bounds, Assumptions, and What Is Not Covered

- **Bounds:** single conversation turn/stream, `faultsLeft = 1`, `crashesLeft = 1`, 4 mutually exclusive turn branches (`terminal`, `adopted`, `pending_hooks`, `tools`).
- **Assumptions:** SQLite provides single-transaction ACID rollback on process crash before `COMMIT` and durability after `COMMIT` on a healthy OS/filesystem.
- **Not covered:** filesystem power-loss/fsync anomalies, SQLite page corruption, live in-memory observer ring buffer publication after commit (`install_model_settlement_observation`), multi-turn tool replay, or Workflow cross-owner staging paths (`publication_terminal_tx` standalone).

## Maintenance

Use `/maintain-formal-verification-skill` to keep `FinalSettlement.tla`, `artifacts/`, and `syncCommit` synchronized whenever `final_settlement.rs` changes.

## Code Mode replay and parking

Run `python3 .agents/skills/verify-rustx-durable/model/check_models.py` from the repository root. The runner checks proofs and models in a temporary directory. It checks `FinalSettlement` and `CodeModeReplay` with their matching configs, then changes one guard or update per run. Each change must trigger its named property. A parse error, a stale mutation or an unrelated violation fails verification.

The replay model covers the tool batch after the assistant requests tools. It does not change the model settlement transaction or its sync record above. The replay sync record and measured results live in [the replay report](artifacts/replay.md). Update the correspondence and rerun the checks when the worker loop, script journal, native wait arbitration or canonical batch transaction changes.
