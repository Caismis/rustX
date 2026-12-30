---
name: verify-mcp-lifecycle
description: Verify MCP transport startup, connection reuse, epoch-guarded catalog reuse and enqueue, and physical settlement on retirement or drain.
---

# Verify MCP lifecycle

A connection publishes a transport only after a successful handshake. A later acquire reuses a healthy transport or settles its unusable predecessor before replacement. Catalog validation belongs to the observed transport and invalidation epoch. An owner's completion means that lease holders and admitted notifications have finished and the physical outcome has been published. Breaking these rules can duplicate processes, dispatch a tool using an obsolete schema, or report a drain as successful while physical termination remains unproven.

**syncCommit** `18edd468a5be7b003f4e82544a62b27693a56dce`

The regression was reproduced at `58fd07d5ac02fc394859162c42a48396ce29f1ea`. At that revision, `McpConnection::close_retired` took the predecessor out of the retirement list and discarded its close error. The physical-settlement rules model the corrected contract. Applying the predecessor settlement mutation restores the original error-handling behavior.

## Run

From the repository root, install Lean 4.19.0 and use a TLC jar with Java. The TLC run used TLC2 revision `6926ea7`. Point `TLC_JAR` and `LEAN_BIN` at the local jar and executable if they are outside the runner's defaults.

```sh
python3 test-support/verify_lifecycles.py McpLifecycle
```

Add `--formal-only` to run TLC and Lean without native build prerequisites.

Read the TLC result with pstack's `/statechart` skill using [the model](model/McpLifecycle.tla), [the configuration](model/McpLifecycle.cfg), and [the view](model/McpLifecycle.view.mjs). For a failure, follow the shortest action path and compare each transition with its Rust boundary below. Apply the listed mutations in a temporary copy to distinguish a violated rule from a TLC or Lean error. A TLC mutation must violate the named invariant or temporal property. The Lean mutations must invalidate settlement, lease safety after close starts, and freshness at enqueue. The full model exceeds the statechart diagram budget. The report still lists verified rules and shortest failure paths.

## Model to code

| Rule | Rust boundary | Implementation witness |
| --- | --- | --- |
| `NegotiatedBeforeUse`, `ConnectOwnsCleanup` | `src/tools/mcp/connect.rs` `connect_owned`, `connect_admitted`, `settle_connect_failure`; `src/tools/mcp/connection.rs` `acquire_owned`, `install_initial`, `close`. The connection holds the state lock through an admitted connect and its cleanup. | `a_server_with_no_shared_revision_fails_with_a_compatibility_error`, `dropped_mcp_preparation_still_owes_physical_settlement` |
| `FreshCatalogReuse`, `FreshEnqueue` | `src/tools/mcp/connection/catalog.rs` `discover_transport_catalog`, `validate_tool`; `src/tools/mcp/request.rs` compares the validated epoch under the invalidation lock and checks activation inside `src/tools/mcp/catalog_store.rs` `poll_dispatch` before advancing the enqueue future; `src/tools/mcp/invalidation.rs` `AdmittedNotification::invalidate`. | `replacement_transport_revalidates_schema_and_coalesces_concurrent_fetches`, `invalidation_after_validation_before_enqueue_refuses_tools_call`, `revocation_and_regrant_before_enqueue_refuses_old_owner` |
| `CloseWithoutLeases`, `CompletionHasEvidence` | `src/tools/mcp/generation.rs` `McpRuntimeBinding::acquire_lease`, `McpRuntimeLease::drop`, `McpRuntimeGenerationInner::maybe_schedule_close` and `wait_close_attempt`. | `full_stdio_generation_rotates_without_revoking_admitted_leases`, `one_failed_mcp_close_never_abandons_a_sibling_runtime` |
| `AdmittedNotificationOnlyWhileOpen`, `NotificationFenced` | `src/tools/mcp/invalidation.rs` `ToolListChangedSink::admit`; `src/tools/mcp/runtime.rs` `McpServerRuntime::close` fences new work, stops the service, crosses the write gate and waits for the process and notification task. | `a_closed_runtime_refuses_admission_and_close_waits_for_an_admitted_one` |
| `PredecessorFailureBlocksReplacement`, `NoForgottenSettlement`, `SuspendedCloseRetained`, `DrainSettles` | `src/tools/mcp/connection.rs` `acquire_owned`, `retire_current`, `close_retired` and `close`. A dropped acquire leaves the close future available to the next acquire or drain. A failed predecessor close must leave a diagnostic visible to later acquire and drain. | `failed_retirement_blocks_replacement_and_survives_drain`, `cancelled_reconnect_keeps_the_retiring_generation_for_drain` |

An activation can be revoked before enqueue. Rust can refuse at that point even if the catalog epoch still matches. A notification already admitted for a retired activation cannot invalidate its replacement. See `retired_notification_cannot_invalidate_a_replacement`. The model covers freshness of the epoch for successful enqueues. It abstracts additional policy refusals and the storage used to share an immutable schema.

The predecessor-settlement mutation checks the original failure path. A transport connects, becomes unusable, and its close returns without physical proof. A later acquire can begin a replacement, or drain can return success without reporting the missing proof. Reverting the mutation blocks replacement and preserves the diagnostic through drain.

For a Rust witness of the notification fence, temporarily remove the closed check from `ToolListChangedSink::admit` and run the named test. The admission after close should fail its assertion. Restore the guard and rerun.

```sh
cargo test -p rustx --lib --all-features --locked -- \
  a_closed_runtime_refuses_admission_and_close_waits_for_an_admitted_one \
  replacement_transport_revalidates_schema_and_coalesces_concurrent_fetches \
  invalidation_after_validation_before_enqueue_refuses_tools_call \
  dropped_mcp_preparation_still_owes_physical_settlement
```

## Bounds

TLC checks three separate slices for one server. Connection acquisition allows two callers, three startup attempts and up to two installed transports. Catalog checking allows two readers, one replacement and two epoch advances. It models successful catalog reuse and validation, then rechecks capture identity at enqueue. Retirement allows two lease holders, one admitted notification and success or failure of physical settlement. Close cancellation can race an admitted handshake. A handshake that already completed can publish before close acquires the connection lock. Safety requires no fairness. Once close is requested with a suspended predecessor, only drain can resume it. Under weak fairness of drain polling and completion, it reaches closed even if no new acquire arrives. The three drain mutations disable takeover, skip the pending poll, or lose its failure. The model assumes the physical close eventually returns for this liveness check.

Lean also checks a single predecessor over arbitrary lists of close polls. Failure survives all later retries and replacement requires a successful poll. Retirement-step induction covers arbitrary finite traces and lease counts, including lease clones before close begins. Natural-number induction shows that equality at enqueue excludes any invalidation since capture under monotonic epoch arithmetic. The epoch proof assumes the Rust counter has not overflowed. These proofs reason about model transitions. Physical process behavior, peer protocols, per-call outcomes and deadlines, failed discovery caching, catalog publication to management, drops outside predecessor cleanup, and ordering across multiple servers remain outside these checks.

When the cited code changes, use pstack's `/maintain-formal-verification-skill` to compare each modeled boundary with Rust, rerun both formal tools and the affected implementation witnesses, and advance the source mapping revision once they agree.
