---
name: verify-execution-transport
description: Check execution lane ownership when changing pairing, recovery, dispatch or revocation.
---

# Verify execution transport

Run `python3 test-support/verify_lifecycles.py ExecutionTransport` with Java, `TLC_JAR`, `LEAN_BIN` (Lean 4.19.0) and Cargo. Use `--formal-only` to skip native witnesses.

**syncCommit** `c23cfb6153eb39eb8e20c12f56977f9170661dad`

| Model | Rust boundary |
| --- | --- |
| ReserveData, PairControl, LoseControl | `crates/execution-server/src/binding.rs` admits a pending data lane and commits the authenticated pair. Control loss permits recovery with a fresh pair. |
| CloseData, Dispatch | `crates/execution-server/src/connection.rs` closes or dispatches against the data connection identity. |
| BeginClose, Deadline, Confirm | `crates/execution-server/src/control.rs` delivers the revocation receipt to the binding owner, which checks the current control identity and cutoff. |

TLC explores one reservation and one replacement with the same admission generation. The deadline abstracts the closing cutoff. Lean assumes fresh data and control identities for any displaced and current pair. It checks authorization independently of generation.

For a counterexample, replay the lane order in `late_predecessor_close_preserves_successor_dispatch_and_confirmation` in `crates/execution-server/src/tests.rs`. The Unix socket witness checks control identity through `same_pair`, closes the predecessor, exchanges a ping and settles through the successor control peer.
