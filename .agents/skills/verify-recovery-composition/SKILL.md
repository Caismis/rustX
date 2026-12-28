---
name: verify-recovery-composition
description: Verify RustX recovered agent settlement, peer reply admission and session cleanup when changing runtime ownership, retirement or recovery.
---

# Verify recovered agent settlement and session cleanup

Run `python3 test-support/verify_lifecycles.py RecoveryComposition` from the repository root with Java, TLC, Lean 4.19.0 and Cargo. Set `TLC_JAR` and `LEAN_BIN` for nonstandard installations. Add `--formal-only` to skip the Rust witnesses.

**syncCommit** `8bdf768c357b7b63e80039874b55965e492fd1e1`

| Transition | Implementation |
| --- | --- |
| Detach, Complete, Reopen | `finish_delegation` in `crates/rustx-durable/src/sqlite/wait.rs` records either an inline collection or a detached notice. The first terminal transition wins. Replay `detached_delivery_survives_reopen_once` and check that reopening cannot change the route or double the delivery. |
| Charge, Expire, Reopen | Reopening preserves the charged steps and original expiry. The model reduces the available decisions to two. Run `cargo test -p rustx-durable --lib activation_budget_survives_reopen_retries_and_failed_starts` for the SQLite transaction. |
| Crash, Reopen | `publish_subagent_terminals` in `crates/rustx-durable/src/recovery.rs` reconstructs a terminal outcome. Check `cold_shared_agent_deletion_retains_unproven_terminal_evidence`. |
| Prove, Publish, Resume | `reconcile_recovered_settlements` in `src/runtime/subagent/registry/recovery_settlement.rs` validates the exact obligation. `send_message_with_attachments` in `agents.rs` checks the previous release. |
| Delete, Confirm, Cleanup | `snapshot_preflight`, `commit_delete`, `confirm_catalog_durability`, `recover_delete` and `finish_delete` in `src/local_runtime/session/deletion.rs` separate visibility from destructive cleanup. Compare `resumed_admission_deletion_requires_exact_generation_settlement_proof` with `deletion_duplicate_recovery_cannot_regress_terminal_or_mint_a_second_snapshot`. |
| Reserve, AdmitReply, LoseWriter, Reconcile | Compare `send` and `reconcile` in `src/local_runtime/session_runtime_manager/peer.rs` with `peer_reply_grants_and_lost_ack_survive_process_exit`. The catalog gate fences the previous writer before receipt lookup. |
| Invalidate, LiveBinding | `peer_membership_and_archive_invalidate_addresses` checks that losing the original binding prevents further delivery. |
| ReadAnswer, AnswerAccess | Compare `Directory::readable` and `Directory::route` with `peer_directory_filters_before_paging_and_rechecks_inbox`, `peer_answer_withholds_observation_after_transient_revocation`, `peer_reply_only_hides_answers_and_spends_oldest_first` and `session_methods_allow_one_explicit_return_without_read_or_steering`. |

The independent peer scenario starts after one initiating input. Two distinct operations compete for its return grant. Each target receipt represents one atomic input and receipt transaction. Writer loss can precede or follow that commit. Lookup may stall indefinitely. Invalidating either endpoint permanently closes this address pair. The inbox switch can change independently. Lean checks that arbitrary recovery traces preserve delivery and unresolved reservations cannot be spent again. Replay identity, grant ordering, steering and native storage atomicity require Rust witnesses.

TLC allows repeated crashes over two sequential activations of one committed child. The snapshot records the generation at the deletion cut. Release denotes validated evidence available to preflight. A crash forgets volatile work and preserves recorded evidence. The model allows missing evidence or failed sync to stall indefinitely. It omits torn writes and individual files. SessionLifecycle covers partial cleanup.

Lean checks that cleanup implies confirmation over arbitrary finite replay histories, foreign keys have no effect and replaying a single event twice preserves its first result. On failure compare the captured generation and deletion record before and after reopen.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
