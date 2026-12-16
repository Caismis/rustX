---
name: verify-session-lifecycle
description: "Check RustX catalog visibility, frozen archive cuts and recoverable deletion when changing session publication or cleanup."
---

# Verify session lifecycle

Run `python3 test-support/verify_lifecycles.py SessionLifecycle` from the repository root with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and Cargo. Add `--formal-only` to skip Rust witnesses.

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

| Model | Rust boundary |
| --- | --- |
| Create, CatalogVisibility | `src/local_runtime/session/creation.rs` prepares private state. In `lineage.rs`, publish_session commits the catalog. Failure before rename leaves the ID hidden. A directory sync error after rename still exposes it. |
| Capture, Append, FrozenExport | `src/session_archive.rs` prepare_inner and write_zip consume a frozen snapshot even when the source advances. |
| Delete, ConfirmedRemoval | `src/local_runtime/session/deletion.rs` commit_delete hides membership. A precommit failure stutters. Uncertain durability requires recover_delete to confirm the same record before cleanup. |
| WorkRetained, RecoveryCompletes | Cleanup run and finish_delete consume private allocations and retire the record. Interrupted work keeps its outstanding obligations. |

TLC explores one session, two source revisions, one successful archive and two private allocations. The archive path serializes deletion behind export. Revision represents the whole cut, omitting encoding, validation, and cross-session contention. Retry covers interruptions after confirmation, including final publication failure. Weak fairness assumes confirmation and retry eventually run. Strong fairness assumes repeatedly attempted cleanup eventually succeeds. Permanent storage failures can prevent completion.

Lean proves conservation of the frozen workset for any size and finite cleanup history. Repeated removals of absent files count as no progress. The model tracks distinct removals across restarts without assuming a persisted per-file cursor.

For a counterexample, locate the first divergent catalog rename, snapshot read or cleanup operation and replay that order in the corresponding Rust witness before changing the model.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
