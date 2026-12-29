---
name: verify-rustx-durable
description: "Formally verify atomic final model settlement (SqliteConversationStore::settle_model_turn_native) in crates/rustx-durable and Code Mode replay using TLA+, TLC, Lean and /statechart. Reach for this skill whenever modifying final settlement transactions, publication terminal/canonical ordering, pending steering adoption at turn boundaries, stop-hook reservations, or crash/reopen recovery."
---

# Verify `rustx-durable` Final Settlement

This skill checks the transaction atomicity, ordering (`C => U => P`), terminal uniqueness, boundary exclusivity, and crash/reopen retry safety of `SqliteConversationStore::settle_model_turn_native` using TLA+, TLC and Lean.

## Coverage & Sync Record

- **syncCommit:** `d2448ef2cf678017fdd38b79ebe9a8c7850e91ee`
- **Covered implementation:**
  - `crates/rustx-durable/src/sqlite/final_settlement.rs`:
    - `SqliteConversationStore::settle_model_turn_native`
    - `SqliteConversationStore::final_publication_terminal_tx` / `validate_publication_terminal_tx` / `finish_publication_terminal_tx`
    - `SqliteConversationStore::canonical_publication_tx`
    - `SqliteConversationStore::adopt_pending_tx`
- **Covered Rust regression tests:**
  - `crates/rustx-durable/src/sqlite/final_settlement_tests.rs::final_model_faults_roll_back_provider_frames_canonical_and_terminal_together`
  - `crates/rustx-durable/src/sqlite/final_settlement_tests.rs::final_model_settlement_atomicity_survives_faults_reopen_and_duplicate_retry`
  - `crates/rustx-durable/src/sqlite/final_settlement_tests.rs::final_model_stages_producer_input_until_its_consuming_request`

Only advance `syncCommit` after verifying that every variable, guard, fault point, and commit boundary in `model/FinalSettlement.tla` still matches the updated Rust code.

## Model-to-Code Correspondence

| TLA+ element | Rust code correspondence |
| --- | --- |
| `BeginSettlement(b)` | Entry to `write_batch_without_prefix` + `stream.terminal_sequence` / `stream.settlement` / `prior_completion` / `has_tools == boundary.is_some()` guards, followed by pre-tool hook reservation (`final_settlement.rs:397-489`) |
| `WriteProviderP` | `persist_event_tx_with_requests(ModelRequestCompleted)` + `during:model_settlement_provider` (`final_settlement.rs:490-501`) |
| `WriteTerminalU` | `final_publication_terminal_tx` + `during:model_settlement_frames` (`final_settlement.rs:502-503`) |
| `WriteCanonicalC` | `canonical_publication_tx` + `during:model_settlement_canonical` (`final_settlement.rs:504-514`) |
| `WriteBoundary` | Exactly one of `AttemptCompleted`, `adopt_pending_tx`, `StageForRequest`, `stop_transition(PendingHooks)` or `ToolCallRequested` (`final_settlement.rs:516-687`) |
| `DeferredInput` | `StageForRequest` leaves producer input pending until the consuming request commits (`final_settlement.rs:543`) |
| `FaultRollback` | Deterministic fault hooks (`fail_publication_terminal_remaining`, `fail_event_remaining`, `fail_adopt_remaining`, `fail_terminal_event_remaining`) aborting the SQLite transaction |
| `CommitTx` | SQLite `COMMIT` (`before:settle_model_turn` -> `after:settle_model_turn`) publishes all staged rows together (`final_settlement.rs:688-698`) |
| `CrashAndReopen` | Process death + `SqliteConversationStore::open_existing` at any stage before or after `COMMIT` |
| `RejectDuplicateRetry` | Re-invoking `settle_model_turn_native` after commit hits `PublicationViolation` without mutating durable state |

Adoption retains an edited input's original digest inside the same transaction. The model treats pending messages as units. The [inbox tests](../../../crates/rustx-durable/src/sqlite/inbox/tests.rs) check the receipt, text block boundaries and edit revisions across adoption.

TLC checked [the properties](model/FinalSettlement.cfg) across [165 states and 285 steps](artifacts/report.md). The [chart](artifacts/chart.mmd) groups branches by transaction phase and hides the final stuttering step. The model checks every branch before the view groups states.

## How to Run

Check whether covered files changed since `syncCommit`:

```bash
git diff --stat d2448ef2cf678017fdd38b79ebe9a8c7850e91ee..HEAD -- crates/rustx-durable/src/sqlite/final_settlement.rs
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
cargo test -p rustx-durable --all-features --locked --lib -- final_model_ script:: wait::
```

## Telling a Real Bug from a Modeling Error

1. Read the shortest counterexample path in `/statechart`'s `report.md`.
2. Replay that exact sequence of steps against `SqliteConversationStore::settle_model_turn_native` in a Rust test (`final_settlement_tests.rs`).
3. If the Rust code exhibits the violation, it is a **real bug**. Never weaken an invariant or hide a branch to make TLC green.
4. If the Rust code rejects a step that the model allowed, update the model action guard to match the real code and document why.

## Bounds, Assumptions, and What Is Not Covered

- **Bounds:** single conversation turn/stream, `faultsLeft = 1`, `crashesLeft = 1`, 5 mutually exclusive turn branches (`terminal`, `adopted`, `stage`, `pending_hooks`, `tools`).
- **Assumptions:** SQLite provides single-transaction ACID rollback on process crash before `COMMIT` and durability after `COMMIT` on a healthy OS/filesystem.
- **Not covered:** filesystem power-loss/fsync anomalies, SQLite page corruption, live in-memory observer ring buffer publication after commit (`install_model_settlement_observation`), multi-turn tool replay, or Workflow cross-owner staging paths (`publication_terminal_tx` standalone).

## Maintenance

Use `/maintain-formal-verification-skill` to keep `FinalSettlement.tla`, `artifacts/`, and `syncCommit` synchronized whenever `final_settlement.rs` changes.

## Code Mode replay and parking

The replay model covers the tool batch after the assistant requests tools. It does not change the model settlement transaction or its sync record above. The replay sync record and measured results live in [the replay report](artifacts/replay.md). Update the correspondence and rerun the checks when the worker loop, script journal, native wait arbitration or canonical batch transaction changes.
