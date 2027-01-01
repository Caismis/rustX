---
name: verify-session-lineage
description: "Check RustX fork and tree branch cuts, private artifact copying, visibility and execution ownership when changing lineage."
---

# Verify session lineage

Run `python3 test-support/verify_lifecycles.py SessionLineage` from the repository root with Java, TLC_JAR, LEAN_BIN (Lean 4.19.0) and Cargo. Add `--formal-only` to skip Rust witnesses.

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

| Model | Rust boundary under src/local_runtime/session |
| --- | --- |
| Prepare, ExactPrefix | `lineage.rs` lineage_cut and remap_seed retain the canonical prefix on the selected side of a resolved boundary. |
| CopyOne, ReadableArtifacts | `artifacts.rs` materialize and copy_artifacts remap binary references. RemoveOriginal checks that a published fork still resolves every retained artifact after source deletion. |
| Abort, AtomicPublication | `lineage.rs` publishes an independent copy at the catalog rename. A branch commits its tree head, node and optional input in one SQLite transaction. |
| NoInheritedAuthority | `prepare_fork_session` and `prepare_branch` create separate conversation identities. Copied history grants no live agent ownership. |

TLC explores one copy from three messages, one distinct binary per message, both sides of the middle message, either destination kind and every copy order. Abort includes private disposal after failed validation or publication. The linked set represents references that still depend on source bytes. Deleting the source session also deletes its branches, so independent removal applies only to forks. Shared uploads, partial tool batches, compaction, byte integrity and nested copies are outside this abstraction.

Lean proves that materializing any resolved prefix under a fixed remapping excludes every later append. The native witnesses exercise boundary selection, failed publication, corruption, cold reopen and independent ownership.

For a failure, compare the retained message IDs, copied files and active node on both sides of the visibility commit. Reproduce the trace at that boundary before revising the abstraction.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
